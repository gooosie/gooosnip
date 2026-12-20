//! Geometry shared by the particle, transition and OCR passes. All intervals
//! are half-open. Only the renderer groups boxes; the document never changes.
use super::RECT;
use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Region {
    pub rect: RECT,
    pub scale: f32,
    pub contributes: bool,
}

pub(super) fn intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// A redundant stroke must not vote on particle scale, even when several
/// earlier boxes cover it together. Skip whole bands while coverage holds.
pub(super) fn covered_by(rect: RECT, previous: &[Region]) -> bool {
    let mut y = rect.top;
    while y < rect.bottom {
        let mut next_y = rect.bottom;
        let mut x = rect.left;
        while x < rect.right {
            let Some(r) = previous
                .iter()
                .map(|b| b.rect)
                .filter(|r| r.top <= y && y < r.bottom && r.left <= x && x < r.right)
                .max_by_key(|r| r.right)
            else {
                return false;
            };
            x = r.right;
            next_y = next_y.min(r.bottom);
        }
        y = next_y;
    }
    true
}

/// Flood through real intersections, never through a group's bounding box.
/// A bridge can join two previously independent groups.
pub(super) fn components(mut pending: Vec<Region>) -> Vec<Vec<Region>> {
    let mut result = Vec::new();
    while let Some(first) = pending.pop() {
        let mut group = vec![first];
        let mut i = 0;
        while i < group.len() {
            let mut j = 0;
            while j < pending.len() {
                if intersects(group[i].rect, pending[j].rect) {
                    group.push(pending.swap_remove(j));
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
        // A covered box can still bridge two touching neighbours. Remove it
        // only after the flood, so it never changes the union's particle DPI.
        group.retain(|r| r.contributes);
        debug_assert!(!group.is_empty());
        result.push(group);
    }
    result
}

pub(super) fn bounds(group: &[Region]) -> RECT {
    group.iter().fold(group[0].rect, |a, b| RECT {
        left: a.left.min(b.rect.left),
        right: a.right.max(b.rect.right),
        top: a.top.min(b.rect.top),
        bottom: a.bottom.max(b.rect.bottom),
    })
}

pub(super) struct Span {
    pub x: Range<usize>,
    // Only non-rectangular boundaries need a cached particle attenuation.
    // This never affects the opacity of the underlying replacement colour.
    pub gain: Vec<u8>,
}

impl Span {
    fn new(x: Range<usize>) -> Self {
        Self {
            x,
            gain: Vec::new(),
        }
    }
}

pub(super) struct Shape {
    full: [Span; 1],
    rows: Vec<Vec<Span>>,
}

/// An exposed edge in local pixel coordinates. 'fixed' is the first
/// covered pixel on the edge, and 'normal' points out of the union.
pub(super) struct Edge {
    pub vertical: bool,
    pub fixed: usize,
    pub along: Range<usize>,
    pub normal: i32,
}

impl Shape {
    fn rectangle(width: usize) -> Self {
        Self {
            full: [Span::new(0..width)],
            rows: Vec::new(),
        }
    }

    pub fn rectangular(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn row(&self, y: usize) -> &[Span] {
        self.rows.get(y).map_or(&self.full, Vec::as_slice)
    }

    pub fn contains(&self, x: usize, y: usize) -> bool {
        self.row(y).iter().any(|s| s.x.contains(&x))
    }

    pub fn union(rect: RECT, members: &[Region]) -> Self {
        Self::scan(rect, members, false).expect("nonempty component")
    }

    pub fn added(rect: RECT, previous: &[Region]) -> Option<Self> {
        Self::scan(rect, previous, true)
    }

    // Scan the union inside 'rect', or its complement for the new stroke.
    // A fully covered stroke has no transition, even when several old masks
    // together cover it. Keep the rectangle fast path for tiled rendering.
    fn scan(rect: RECT, boxes: &[Region], difference: bool) -> Option<Self> {
        let w = (rect.right - rect.left) as usize;
        let h = (rect.bottom - rect.top) as usize;
        let mut clipped = Vec::new();
        for b in boxes {
            let r = b.rect;
            if !intersects(r, rect) {
                continue;
            }
            let x = (r.left.max(rect.left) - rect.left) as usize
                ..(r.right.min(rect.right) - rect.left) as usize;
            let y = (r.top.max(rect.top) - rect.top) as usize
                ..(r.bottom.min(rect.bottom) - rect.top) as usize;
            if x.len() == w && y.len() == h {
                return (!difference).then(|| Self::rectangle(w));
            }
            clipped.push((x, y));
        }
        if clipped.is_empty() {
            return difference.then(|| Self::rectangle(w));
        }
        let mut shape = Self::rectangle(w);
        let mut intervals = Vec::new();
        let mut area = 0;
        for y in 0..h {
            intervals.clear();
            intervals.extend(
                clipped
                    .iter()
                    .filter(|(_, ys)| ys.contains(&y))
                    .map(|(xs, _)| (xs.start, xs.end)),
            );
            intervals.sort_unstable();
            let mut row = Vec::new();
            let mut end = 0;
            for &(a, b) in &intervals {
                if difference {
                    if a > end {
                        row.push(Span::new(end..a));
                    }
                } else if !row.is_empty() && a <= end {
                    row.last_mut().unwrap().x.end = end.max(b);
                } else {
                    row.push(Span::new(a..b));
                }
                end = end.max(b);
            }
            if difference && end < w {
                row.push(Span::new(end..w));
            }
            area += row.iter().map(|s| s.x.len()).sum::<usize>();
            shape.rows.push(row);
        }
        if area == w * h {
            shape.rows.clear();
        }
        (area != 0).then_some(shape)
    }

    /// Vertical edges are the ends of runs. Horizontal edges are only the
    /// parts of a run not covered by the next row in that direction.
    pub fn outline(&self) -> Vec<Edge> {
        let mut edges = Vec::new();
        for (y, row) in self.rows.iter().enumerate() {
            for s in row {
                for normal in [-1, 1] {
                    let fixed = if normal < 0 { s.x.start } else { s.x.end - 1 };
                    edges.push(Edge {
                        vertical: true,
                        fixed,
                        along: y..y + 1,
                        normal,
                    });
                    let neighbor = self.rows.get(y.wrapping_add_signed(normal as isize));
                    let mut start = s.x.start;
                    for other in neighbor.into_iter().flatten() {
                        if other.x.start >= s.x.end {
                            break;
                        }
                        if start < other.x.start {
                            edges.push(Edge {
                                vertical: false,
                                fixed: y,
                                along: start..other.x.start,
                                normal,
                            });
                        }
                        start = start.max(other.x.end);
                        if start >= s.x.end {
                            break;
                        }
                    }
                    if start < s.x.end {
                        edges.push(Edge {
                            vertical: false,
                            fixed: y,
                            along: start..s.x.end,
                            normal,
                        });
                    }
                }
            }
        }
        edges.sort_unstable_by_key(|e| (e.vertical, e.normal, e.fixed, e.along.start));
        edges.dedup_by(|next, prev| {
            if next.vertical == prev.vertical
                && next.normal == prev.normal
                && next.fixed == prev.fixed
                && next.along.start == prev.along.end
            {
                prev.along.end = next.along.end;
                true
            } else {
                false
            }
        });
        edges
    }

    /// Cache distances only around the true outline. Internal rectangle sides
    /// have no influence on the particle density, even for a one-pixel overlap.
    pub fn feather(&mut self, edges: &[Edge], scale: f32) {
        if self.rectangular() {
            return;
        }
        let feather = 3.2 * scale;
        let radius = 7.5 * scale;
        let strip = radius.ceil() as usize;
        let width = self.full[0].x.end;
        let mut factors = vec![255u8; width];
        for y in 0..self.rows.len() {
            factors.fill(255);
            // Horizontal segments also describe the convex and concave
            // corners. Round convex tips and fade toward concave notches.
            for e in edges
                .iter()
                .filter(|e| !e.vertical && e.fixed.abs_diff(y) < strip)
            {
                if (y as i32 - e.fixed as i32) * e.normal > 0 {
                    continue;
                }
                let dy = y.abs_diff(e.fixed) as f32 + 0.5;
                let a = e.along.start;
                let b = e.along.end;
                let left_corner = a == 0 || !self.contains(a - 1, e.fixed);
                let right_corner = b == width || !self.contains(b, e.fixed);
                let r = radius.min((b - a) as f32 * 0.5);
                let start = a.saturating_sub(strip);
                let band = &mut factors[start..(b + strip).min(width)];
                for (i, factor) in band.iter_mut().enumerate() {
                    let x = start + i;
                    let left = x as f32 + 0.5 - a as f32;
                    let right = b as f32 - x as f32 - 0.5;
                    let (dx, convex) = if left < right {
                        (left, left_corner)
                    } else {
                        (right, right_corner)
                    };
                    let distance = if dx < 0.0 {
                        dx.hypot(dy)
                    } else if convex && dx < r && dy < r {
                        r - (r - dx).hypot(r - dy)
                    } else {
                        dy
                    };
                    *factor = (*factor).min(gain(distance, feather));
                }
            }
            for s in &mut self.rows[y] {
                let n = s.x.len();
                let f = &mut factors[s.x.clone()];
                for x in 0..strip.min(n) {
                    let amount = gain(x as f32 + 0.5, feather);
                    f[x] = f[x].min(amount);
                    f[n - 1 - x] = f[n - 1 - x].min(amount);
                }
                s.gain = f.to_vec();
            }
        }
    }
}

fn gain(distance: f32, feather: f32) -> u8 {
    let s = (distance / feather).clamp(0.0, 1.0);
    (255.0 * s * s * (3.0 - 2.0 * s)).round() as u8
}
