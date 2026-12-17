//! Picking and reversible object transforms; document coordinates are physical pixels.
use super::*;
use crate::selection::{hit_radius, Hit};
use windows::Win32::{Foundation::SIZE, Graphics::Gdi::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handle {
    TopLeft,
    TopRight,
    BottomRight,
    BottomLeft,
    Start,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ObjectHit {
    pub(crate) index: usize,
    pub(crate) handle: Option<Handle>,
}
impl ObjectHit {
    pub(crate) fn cursor(self) -> Hit {
        match self.handle {
            Some(Handle::TopLeft | Handle::BottomRight) => Hit::TopLeft,
            Some(Handle::TopRight | Handle::BottomLeft) => Hit::TopRight,
            _ => Hit::Move,
        }
    }
}

pub(super) struct Transform {
    index: usize,
    handle: Option<Handle>,
    start: POINT,
    before: Mark,
}

impl Mark {
    fn style(&self) -> Style {
        match self {
            Self::Path { style, .. } | Self::Text { style, .. } => *style,
        }
    }
    fn style_mut(&mut self) -> &mut Style {
        match self {
            Self::Path { style, .. } | Self::Text { style, .. } => style,
        }
    }

    pub(super) fn bounds(&self) -> RECT {
        match self {
            Self::Text { point, text, style } => {
                let size = text_extent(text, *style);
                RECT {
                    left: point.x,
                    top: point.y,
                    right: point.x + size.cx,
                    bottom: point.y + size.cy,
                }
            }
            Self::Path { points, .. } => {
                let first = points[0];
                let mut rect = RECT {
                    left: first.x,
                    top: first.y,
                    right: first.x,
                    bottom: first.y,
                };
                for point in points {
                    rect.left = rect.left.min(point.x);
                    rect.right = rect.right.max(point.x);
                    rect.top = rect.top.min(point.y);
                    rect.bottom = rect.bottom.max(point.y);
                }
                rect.right = rect.right.max(rect.left + 1);
                rect.bottom = rect.bottom.max(rect.top + 1);
                rect
            }
        }
    }

    pub(super) fn visual_bounds(&self) -> RECT {
        let bounds = self.bounds();
        if self.is_redaction() {
            let pad = redaction::pad_for_dpi(self.style().dpi);
            RECT {
                left: bounds.left - pad,
                top: bounds.top - pad,
                right: bounds.right + 1 + pad,
                bottom: bounds.bottom + 1 + pad,
            }
        } else {
            bounds
        }
    }

    fn handles(&self, r: RECT) -> Vec<(POINT, Handle)> {
        if let Self::Path {
            tool: Tool::Arrow,
            points,
            ..
        } = self
        {
            return vec![
                (points[0], Handle::Start),
                (*points.last().unwrap(), Handle::End),
            ];
        }
        vec![
            (
                POINT {
                    x: r.left,
                    y: r.top,
                },
                Handle::TopLeft,
            ),
            (
                POINT {
                    x: r.right,
                    y: r.top,
                },
                Handle::TopRight,
            ),
            (
                POINT {
                    x: r.right,
                    y: r.bottom,
                },
                Handle::BottomRight,
            ),
            (
                POINT {
                    x: r.left,
                    y: r.bottom,
                },
                Handle::BottomLeft,
            ),
        ]
    }

    fn contains(&self, point: POINT, interior: bool) -> bool {
        if let Self::Path {
            tool: Tool::Arrow,
            points,
            style,
        } = self
        {
            let first = points[0];
            let last = *points.last().unwrap();
            let dx = (last.x - first.x) as f32;
            let dy = (last.y - first.y) as f32;
            let length = dx.hypot(dy);
            if length >= 1.0 {
                let head = (style.stroke() * 3.8).max(10.0).min(length * 0.65);
                let (ux, uy) = (dx / length, dy / length);
                let (bx, by) = (last.x as f32 - ux * head, last.y as f32 - uy * head);
                let vertices = [
                    (last.x as f32, last.y as f32),
                    (bx - uy * head * 0.48, by + ux * head * 0.48),
                    (bx + uy * head * 0.48, by - ux * head * 0.48),
                ];
                let mut positive = false;
                let mut negative = false;
                for i in 0..3 {
                    let a = vertices[i];
                    let b = vertices[(i + 1) % 3];
                    let cross =
                        (point.x as f32 - a.0) * (b.1 - a.1) - (point.y as f32 - a.1) * (b.0 - a.0);
                    positive |= cross > 0.0;
                    negative |= cross < 0.0;
                }
                if !(positive && negative) {
                    return true;
                }
            }
        }
        if self.is_redaction() {
            let r = self.visual_bounds();
            return point.x >= r.left
                && point.x < r.right
                && point.y >= r.top
                && point.y < r.bottom;
        }
        let bounds = self.bounds();
        let pad = self.style().stroke() / 2.0 + 5.0;
        let inside = point.x as f32 >= bounds.left as f32 - pad
            && point.x as f32 <= bounds.right as f32 + pad
            && point.y as f32 >= bounds.top as f32 - pad
            && point.y as f32 <= bounds.bottom as f32 + pad;
        if !inside {
            return false;
        }
        match self {
            Self::Text { .. } => true,
            Self::Path {
                tool: Tool::Rectangle,
                ..
            } if interior => true,
            Self::Path {
                tool: Tool::Rectangle,
                points,
                ..
            } => {
                let a = points[0];
                let b = *points.last().unwrap();
                let c = POINT { x: a.x, y: b.y };
                let d = POINT { x: b.x, y: a.y };
                [(a, c), (c, b), (b, d), (d, a)]
                    .iter()
                    .any(|(a, b)| distance(point, *a, *b) <= pad)
            }
            Self::Path { points, .. } => {
                if points.len() == 1 {
                    distance(point, points[0], points[0]) <= pad
                } else {
                    points
                        .windows(2)
                        .any(|p| distance(point, p[0], p[1]) <= pad)
                }
            }
        }
    }

    fn translate(&mut self, dx: i32, dy: i32) {
        let shift = |p: &mut POINT| {
            p.x += dx;
            p.y += dy;
        };
        match self {
            Self::Text { point, .. } => shift(point),
            Self::Path { points, .. } => points.iter_mut().for_each(shift),
        }
    }
}

fn distance(p: POINT, a: POINT, b: POINT) -> f32 {
    let (dx, dy) = ((b.x - a.x) as f32, (b.y - a.y) as f32);
    let (px, py) = ((p.x - a.x) as f32, (p.y - a.y) as f32);
    let t = if dx == 0.0 && dy == 0.0 {
        0.0
    } else {
        ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0)
    };
    (px - dx * t).hypot(py - dy * t)
}

fn clamp_rect(r: RECT, clip: RECT) -> RECT {
    let left = r.left.clamp(clip.left, clip.right);
    let top = r.top.clamp(clip.top, clip.bottom);
    RECT {
        left,
        top,
        right: r.right.clamp(left, clip.right),
        bottom: r.bottom.clamp(top, clip.bottom),
    }
}

impl Document {
    pub(crate) fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub(crate) fn is_transforming(&self) -> bool {
        self.transform.is_some()
    }
    #[cfg(test)]
    pub(crate) fn selected_bounds(&self) -> Option<RECT> {
        self.selected
            .and_then(|i| self.marks.get(i))
            .map(Mark::bounds)
    }
    pub(crate) fn selected_frame(&self, clip: RECT) -> Option<RECT> {
        self.selected
            .and_then(|i| self.marks.get(i))
            .map(|mark| {
                let r = mark.visual_bounds();
                if mark.is_redaction() {
                    clamp_rect(r, clip)
                } else {
                    r
                }
            })
            .filter(|r| r.left < r.right && r.top < r.bottom)
    }
    pub(crate) fn draft_redaction_frame(&self, clip: RECT) -> Option<RECT> {
        let mark = self.draft.as_ref()?;
        let Mark::Path {
            tool: Tool::Redact,
            points,
            ..
        } = mark
        else {
            return None;
        };
        if points.len() < 2 || points[0] == points[1] {
            return None;
        }
        Some(clamp_rect(mark.visual_bounds(), clip))
    }
    pub(crate) fn selected_handles_in(&self, clip: RECT) -> Vec<(POINT, Handle)> {
        match (self.selected, self.selected_frame(clip)) {
            (Some(i), Some(frame)) => self.marks[i].handles(frame),
            _ => Vec::new(),
        }
    }
    pub(crate) fn deselect(&mut self) {
        self.selected = None;
    }

    pub(crate) fn pick_with_dpi(
        &self,
        point: POINT,
        clip: RECT,
        dpi_at: impl Fn(POINT) -> i32,
    ) -> Option<ObjectHit> {
        if let Some(index) = self.selected {
            if let Some((_, handle)) = self.selected_handles_in(clip).into_iter().find(|(p, _)| {
                // Handle size follows its monitor; the mark's DPI only controls its ink.
                let radius = hit_radius(dpi_at(*p)) as u32;
                p.x.abs_diff(point.x) <= radius && p.y.abs_diff(point.y) <= radius
            }) {
                return Some(ObjectHit {
                    index,
                    handle: Some(handle),
                });
            }
        }
        if self.tool == Some(Tool::Redact) {
            // While redacting, allow moving the currently selected mask via its
            // interior, but let clicks anywhere else (including right beside or
            // overlapping older masks and existing ink) immediately start a new mask.
            return self
                .selected
                .filter(|&i| self.marks[i].is_redaction() && self.marks[i].contains(point, false))
                .map(|index| ObjectHit {
                    index,
                    handle: None,
                });
        }
        // Masks are always painted last. A click must not edit a hidden text object.
        let visible = self
            .marks
            .iter()
            .rposition(|m| m.is_redaction() && m.contains(point, false))
            .or_else(|| {
                self.marks
                    .iter()
                    .rposition(|m| !m.is_redaction() && m.contains(point, false))
            })
            .map(|index| ObjectHit {
                index,
                handle: None,
            });
        visible.or_else(|| {
            if self.tool != Some(Tool::Select) {
                return None;
            }
            self.marks
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, mark)| {
                    mark.contains(point, true).then_some(ObjectHit {
                        index,
                        handle: None,
                    })
                })
        })
    }

    fn sync_style_from(&mut self, index: usize) {
        let mark = &self.marks[index];
        if mark.is_redaction() {
            return;
        }
        let style = mark.style();
        self.style.color = style.color;
        self.style.weight = style.weight;
        self.style.font_scale = style.font_scale;
    }

    pub(crate) fn begin_transform(&mut self, hit: ObjectHit, point: POINT) {
        self.selected = Some(hit.index);
        self.sync_style_from(hit.index);
        if self.tool.is_none() {
            self.tool = Some(Tool::Select);
        }
        self.transform = Some(Transform {
            index: hit.index,
            handle: hit.handle,
            start: point,
            before: self.marks[hit.index].clone(),
        });
    }

    pub(crate) fn update_transform(&mut self, point: POINT, clip: RECT) {
        let Some(edit) = &self.transform else {
            return;
        };
        let mut mark = edit.before.clone();
        let bounds = mark.bounds();
        let dx = point.x - edit.start.x;
        let dy = point.y - edit.start.y;
        if let Some(handle) = edit.handle {
            if matches!(handle, Handle::Start | Handle::End) {
                if let Mark::Path { points, .. } = &mut mark {
                    let last = points.len() - 1;
                    let index = if handle == Handle::Start { 0 } else { last };
                    let old = points[index];
                    points[index] = clamp(
                        POINT {
                            x: old.x + dx,
                            y: old.y + dy,
                        },
                        clip,
                    );
                }
            } else {
                // A clipped handle starts at the visible edge. Convert its
                // displacement back to path coordinates, preserving hidden
                // portions on axes where the user did not move the handle.
                let pad = mark
                    .is_redaction()
                    .then(|| redaction::pad_for_dpi(mark.style().dpi));
                let leading = |start: i32, end: i32, low: i32, delta: i32| {
                    if let Some(pad) = pad {
                        if delta == 0 || (start <= low + pad && delta < 0) {
                            return start;
                        }
                        return (start.max(low + pad) + delta).max(low).min(end - 3);
                    }
                    (start + delta).clamp(low, (end - 3).max(low))
                };
                let trailing = |start: i32, end: i32, high: i32, delta: i32| {
                    if let Some(pad) = pad {
                        if delta == 0 || (end >= high - pad - 1 && delta > 0) {
                            return end;
                        }
                        return (end.min(high - pad - 1) + delta)
                            .min(high - 1)
                            .max(start + 3);
                    }
                    (end + delta).clamp((start + 3).min(high), high)
                };
                let mut resized = bounds;
                if matches!(handle, Handle::TopLeft | Handle::BottomLeft) {
                    resized.left = leading(bounds.left, bounds.right, clip.left, dx);
                } else {
                    resized.right = trailing(bounds.left, bounds.right, clip.right, dx);
                }
                if matches!(handle, Handle::TopLeft | Handle::TopRight) {
                    resized.top = leading(bounds.top, bounds.bottom, clip.top, dy);
                } else {
                    resized.bottom = trailing(bounds.top, bounds.bottom, clip.bottom, dy);
                }
                match &mut mark {
                    Mark::Path { points, .. } => {
                        for point in points {
                            point.x = resized.left
                                + ((point.x - bounds.left) as f64
                                    * (resized.right - resized.left) as f64
                                    / (bounds.right - bounds.left) as f64)
                                    .round() as i32;
                            point.y = resized.top
                                + ((point.y - bounds.top) as f64
                                    * (resized.bottom - resized.top) as f64
                                    / (bounds.bottom - bounds.top) as f64)
                                    .round() as i32;
                        }
                    }
                    Mark::Text { point, style, text } => {
                        let sx = (resized.right - resized.left) as f32
                            / (bounds.right - bounds.left) as f32;
                        let sy = (resized.bottom - resized.top) as f32
                            / (bounds.bottom - bounds.top) as f32;
                        let ratio = if (sx - 1.0).abs() >= (sy - 1.0).abs() {
                            sx
                        } else {
                            sy
                        };
                        style.font_scale =
                            (style.font_scale * ratio.clamp(0.2, 10.0)).clamp(0.15, 32.0);
                        let size = text_extent(text, *style);
                        point.x = if matches!(handle, Handle::TopLeft | Handle::BottomLeft) {
                            bounds.right - size.cx
                        } else {
                            bounds.left
                        };
                        point.y = if matches!(handle, Handle::TopLeft | Handle::TopRight) {
                            bounds.bottom - size.cy
                        } else {
                            bounds.top
                        };
                        point.x = point
                            .x
                            .clamp(clip.left, (clip.right - size.cx).max(clip.left));
                        point.y = point
                            .y
                            .clamp(clip.top, (clip.bottom - size.cy).max(clip.top));
                    }
                }
            }
        } else {
            let range = |start: i32, end: i32, low: i32, high: i32| {
                if end - start > high - low {
                    ((high - end).min(0), (low - start).max(0))
                } else {
                    ((low - start).min(0), (high - end).max(0))
                }
            };
            let (min_x, max_x) = range(bounds.left, bounds.right, clip.left, clip.right);
            let (min_y, max_y) = range(bounds.top, bounds.bottom, clip.top, clip.bottom);
            mark.translate(dx.clamp(min_x, max_x), dy.clamp(min_y, max_y));
        }
        if mark != self.marks[edit.index] {
            self.marks[edit.index] = mark;
            self.changed();
        }
    }

    pub(crate) fn end_transform(&mut self, point: POINT, clip: RECT) {
        self.update_transform(point, clip);
        if let Some(edit) = self.transform.take() {
            if edit.before != self.marks[edit.index] {
                self.history.push(Edit::Changed {
                    index: edit.index,
                    before: edit.before,
                });
            }
        }
    }

    pub(crate) fn cancel_transform(&mut self) {
        if let Some(edit) = self.transform.take() {
            self.marks[edit.index] = edit.before;
            self.changed();
        }
    }

    pub(crate) fn delete_selected(&mut self) {
        // Undo must restore the original position. Drop the drag index before
        // removing a mark, otherwise the next mouse event edits its neighbour.
        self.cancel_transform();
        if let Some(index) = self.selected.take() {
            let mark = self.marks.remove(index);
            self.history.push(Edit::Removed { index, mark });
            self.changed();
        }
    }

    /// Nudge the selected annotation by `(dx, dy)` pixels inside `clip`,
    /// recording an undoable history step.
    pub(crate) fn nudge_selected(&mut self, dx: i32, dy: i32, clip: RECT) -> bool {
        let Some(index) = self.selected else {
            return false;
        };
        let before = self.marks[index].clone();
        let bounds = before.bounds();
        let range = |start: i32, end: i32, low: i32, high: i32| {
            if end - start > high - low {
                ((high - end).min(0), (low - start).max(0))
            } else {
                ((low - start).min(0), (high - end).max(0))
            }
        };
        let (min_x, max_x) = range(bounds.left, bounds.right, clip.left, clip.right);
        let (min_y, max_y) = range(bounds.top, bounds.bottom, clip.top, clip.bottom);
        let clamped_x = dx.clamp(min_x, max_x);
        let clamped_y = dy.clamp(min_y, max_y);
        if clamped_x == 0 && clamped_y == 0 {
            return false;
        }
        self.marks[index].translate(clamped_x, clamped_y);
        self.history.push(Edit::Changed { index, before });
        self.changed();
        true
    }

    pub(crate) fn set_color(&mut self, color: usize) {
        self.style.color = color.min(COLORS.len() - 1);
        self.restyle_selected(false);
    }
    pub(crate) fn is_redaction_active(&self) -> bool {
        self.tool == Some(Tool::Redact)
            || self.selected.is_some_and(|i| self.marks[i].is_redaction())
    }
    pub(crate) fn set_weight(&mut self, weight: usize) {
        self.style.weight = weight.min(2);
        self.style.font_scale = 1.0;
        self.restyle_selected(true);
    }
    fn restyle_selected(&mut self, weight: bool) {
        if let Some(index) = self.selected {
            if self.marks[index].is_redaction() {
                return;
            }
            let before = self.marks[index].clone();
            let style = self.marks[index].style_mut();
            if weight {
                style.weight = self.style.weight;
                style.font_scale = 1.0;
            } else {
                style.color = self.style.color;
            }
            if before != self.marks[index] {
                self.history.push(Edit::Changed { index, before });
                self.changed();
            }
        }
    }

    pub(crate) fn text(&self, index: usize) -> Option<(POINT, String, Style)> {
        match self.marks.get(index)? {
            Mark::Text { point, text, style } => Some((*point, text.clone(), *style)),
            _ => None,
        }
    }
    pub(crate) fn begin_text_edit(&mut self, index: usize) {
        self.selected = Some(index);
        self.sync_style_from(index);
        self.editing_text = Some(index);
        self.changed();
    }
    pub(crate) fn cancel_text_edit(&mut self) {
        if self.editing_text.take().is_some() {
            self.changed();
        }
    }
    pub(crate) fn finish_text_edit(
        &mut self,
        index: Option<usize>,
        point: POINT,
        text: String,
        style: Style,
    ) {
        self.cancel_text_edit();
        if let Some(index) = index {
            self.selected = Some(index);
            if text.trim().is_empty() {
                self.delete_selected();
                return;
            }
            let mark = Mark::Text { point, text, style };
            if mark != self.marks[index] {
                let before = std::mem::replace(&mut self.marks[index], mark);
                self.history.push(Edit::Changed { index, before });
                self.changed();
            }
        } else {
            self.add_text(point, text, style);
        }
    }
}

fn text_extent(text: &str, style: Style) -> SIZE {
    let pixels = style.font_pixels();
    let mut width = 1;
    let mut lines = 0;
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return SIZE {
                cx: (text.chars().count() as i32 * pixels).max(1),
                cy: pixels * 2,
            };
        }
        let font = CreateFontW(
            -pixels,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            ANTIALIASED_QUALITY.0 as u32,
            DEFAULT_PITCH.0 as u32,
            w!("Segoe UI"),
        );
        let previous = if !font.is_invalid() {
            SelectObject(dc, font)
        } else {
            HGDIOBJ::default()
        };
        for line in text.split('\n') {
            let line: Vec<_> = line.trim_end_matches('\r').encode_utf16().collect();
            let mut size = SIZE::default();
            if !line.is_empty() {
                let _ = GetTextExtentPoint32W(dc, &line, &mut size);
            }
            width = width.max(size.cx);
            lines += 1;
        }
        if !previous.is_invalid() {
            SelectObject(dc, previous);
        }
        if !font.is_invalid() {
            let _ = DeleteObject(font);
        }
        let _ = DeleteDC(dc);
    }
    SIZE {
        cx: width + pixels / 3 + 2,
        cy: ((pixels as f32 * 1.4).ceil() as i32 * lines.max(1)).max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    impl Document {
        fn pick(&self, point: POINT) -> Option<ObjectHit> {
            self.pick_with_dpi(point, clip(), |_| 96)
        }
    }
    fn clip() -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        }
    }
    fn p(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }
    fn rectangle() -> Document {
        let mut doc = Document {
            tool: Some(Tool::Rectangle),
            ..Default::default()
        };
        doc.begin(p(40, 40), clip(), 96);
        doc.end(p(140, 100), clip());
        doc
    }

    #[test]
    fn deleting_a_dragged_mask_cancels_the_drag_and_preserves_its_neighbour() {
        for has_neighbour in [false, true] {
            let mut doc = Document {
                tool: Some(Tool::Redact),
                ..Default::default()
            };
            doc.begin(p(30, 40), clip(), 96);
            doc.end(p(170, 100), clip());
            if has_neighbour {
                doc.begin(p(200, 50), clip(), 96);
                doc.end(p(340, 110), clip());
            }
            let original = doc.marks.clone();
            doc.tool = Some(Tool::Select);
            doc.begin_transform(doc.pick(p(80, 70)).unwrap(), p(80, 70));
            doc.update_transform(p(100, 90), clip());
            doc.delete_selected();
            assert!(!doc.is_transforming());
            doc.end_transform(p(105, 95), clip());
            assert!(doc.marks == original[1..]);
            doc.undo();
            assert!(doc.marks == original);
        }
    }

    #[test]
    fn cropped_redaction_handles_resize_from_the_visible_edges() {
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(p(30, 40), clip(), 144);
        doc.end(p(330, 240), clip());
        let cropped = RECT {
            left: 95,
            top: 80,
            right: 235,
            bottom: 185,
        };
        let original = doc.marks[0].clone();
        for (corner, handle) in doc.selected_handles_in(cropped) {
            let hit = doc.pick_with_dpi(corner, cropped, |_| 144).unwrap();
            assert_eq!(hit.handle, Some(handle));
            doc.begin_transform(hit, corner);
            doc.end_transform(corner, cropped);
            assert!(doc.marks[0] == original);
            let x = if corner.x == cropped.left { 10 } else { -10 };
            let y = if corner.y == cropped.top { 15 } else { -15 };
            let target = p(corner.x + x, corner.y + y);
            doc.begin_transform(hit, corner);
            doc.end_transform(target, cropped);
            assert!(doc.selected_handles_in(cropped).contains(&(target, handle)));
            doc.undo();
            assert!(doc.marks[0] == original);
            doc.selected = Some(0);
        }
    }

    #[test]
    fn redactions_can_cover_ink_and_be_moved_resized_and_undone() {
        let mut doc = rectangle();
        doc.deselect();
        doc.tool = Some(Tool::Redact);
        assert!(doc.pick(p(40, 40)).is_none());
        doc.begin(p(40, 40), clip(), 96);
        doc.end(p(150, 100), clip());
        doc.add_text(p(60, 50), "secret".into(), Style::default());
        doc.deselect();
        doc.tool = Some(Tool::Select);
        let hit = doc.pick(p(75, 60)).unwrap();
        assert_eq!(hit.index, 1);
        doc.begin_transform(hit, p(75, 60));
        doc.end_transform(p(85, 70), clip());
        assert!(doc.is_redaction_active());
        assert_eq!(doc.selected_bounds().unwrap().left, 50);
        doc.begin_transform(doc.pick(p(160, 110)).unwrap(), p(160, 110));
        doc.end_transform(p(180, 130), clip());
        assert_eq!(doc.selected_bounds().unwrap().bottom, 130);
        doc.delete_selected();
        assert!(!doc.has_redactions());
        doc.undo();
        doc.undo();
        doc.undo();
        assert_eq!(doc.marks[1].bounds().left, 40);
        assert_eq!(doc.marks[1].bounds().bottom, 100);
    }

    #[test]
    fn redacting_adjacent_lines_preserves_tool_and_isolates_style_from_ink() {
        let mut doc = Document {
            tool: Some(Tool::Rectangle),
            ..Default::default()
        };
        doc.set_color(2);
        doc.set_weight(2);
        doc.begin(p(20, 20), clip(), 96);
        doc.end(p(120, 60), clip());

        // Switch to Redact and draw line 1.
        doc.deselect();
        doc.tool = Some(Tool::Redact);
        doc.begin(p(40, 100), clip(), 96);
        assert!(doc.draft_redaction_frame(clip()).is_none());
        doc.update(p(160, 100), clip());
        // Horizontal swipe still gets a live guide frame before pulling down.
        assert!(doc.draft_redaction_frame(clip()).is_some());
        doc.end(p(160, 118), clip());
        assert_eq!(
            doc.selected_frame(clip()),
            Some(RECT {
                left: 38,
                top: 98,
                right: 163,
                bottom: 121
            })
        );

        // Adjusting a corner handle must NOT hijack the active Redact tool back to Select.
        let handle_hit = doc.pick(p(163, 121)).unwrap();
        assert_eq!(handle_hit.handle, Some(Handle::BottomRight));
        doc.begin_transform(handle_hit, p(163, 121));
        doc.end_transform(p(170, 121), clip());
        assert_eq!(doc.tool, Some(Tool::Redact));

        // Clicking 4px below line 1's visual bottom (121 + 4 = 125) must NOT grab line 1,
        // even though active stroke weight is Thick (2).
        assert!(doc.pick(p(80, 125)).is_none());
        doc.begin(p(40, 125), clip(), 96);
        doc.end(p(150, 142), clip());
        assert_eq!(doc.marks.len(), 3);

        // Clicking an older unselected redaction while still in Redact starts a new overlap
        // rather than grabbing the older mask.
        assert!(doc.pick(p(80, 110)).is_none());

        // Selecting a redaction must preserve the user's preferred ink color and weight.
        doc.deselect();
        doc.tool = Some(Tool::Select);
        doc.set_color(3);
        doc.set_weight(0);
        let mask_hit = doc.pick(p(80, 110)).unwrap();
        doc.begin_transform(mask_hit, p(80, 110));
        doc.end_transform(p(80, 110), clip());
        assert_eq!(doc.style.color, 3);
        assert_eq!(doc.style.weight, 0);
    }

    #[test]
    fn picking_prefers_top_objects_and_selected_handles_and_does_not_hit_empty_ink() {
        let mut doc = rectangle();
        assert!(doc.pick(p(80, 70)).is_none());
        assert_eq!(doc.pick(p(40, 40)).unwrap().handle, Some(Handle::TopLeft));
        doc.tool = Some(Tool::Select);
        assert_eq!(doc.pick(p(80, 70)).unwrap().index, 0);
        doc.add_text(p(70, 60), "top".into(), Style::default());
        assert_eq!(doc.pick(p(80, 70)).unwrap().index, 1);
        doc.tool = Some(Tool::Rectangle);
        doc.begin(p(20, 20), clip(), 96);
        doc.end(p(200, 160), clip());
        doc.tool = Some(Tool::Select);
        assert_eq!(
            doc.pick(p(80, 70)).unwrap().index,
            1,
            "empty rectangle interiors must not hide visible text"
        );
        assert!(doc.pick(p(350, 250)).is_none());
    }

    #[test]
    fn handle_hits_follow_the_monitor_after_moving_in_both_dpi_directions() {
        let dpi_at = |point: POINT| if point.x < 200 { 96 } else { 192 };
        let mut doc = rectangle();
        assert!(doc.nudge_selected(200, 0, clip()));
        let click = p(233, 40); // 7px from the enlarged handle at (240, 40).
        let hit = doc.pick_with_dpi(click, clip(), dpi_at).unwrap();
        assert_eq!(hit.handle, Some(Handle::TopLeft));
        assert_eq!(doc.marks[0].style().dpi, 96);
        doc.begin_transform(hit, click);
        doc.end_transform(p(238, 45), clip());
        assert_eq!(
            doc.selected_bounds().unwrap(),
            RECT {
                left: 245,
                top: 45,
                right: 340,
                bottom: 100
            }
        );

        let mut doc = Document {
            tool: Some(Tool::Rectangle),
            ..Default::default()
        };
        doc.begin(p(240, 40), clip(), 192);
        doc.end(p(340, 100), clip());
        assert!(doc.nudge_selected(-200, 0, clip()));
        assert_eq!(doc.marks[0].style().dpi, 192);
        assert_eq!(
            doc.pick_with_dpi(p(33, 40), clip(), dpi_at).unwrap().handle,
            None
        );
        assert_eq!(
            doc.pick_with_dpi(p(34, 40), clip(), dpi_at).unwrap().handle,
            Some(Handle::TopLeft)
        );
    }

    #[test]
    fn handle_hits_use_the_center_dpi_when_the_object_spans_a_monitor_seam() {
        let mut doc = Document {
            tool: Some(Tool::Rectangle),
            ..Default::default()
        };
        doc.begin(p(100, 40), clip(), 96);
        doc.end(p(201, 140), clip());
        let dpi_at = |point: POINT| if point.x < 200 { 96 } else { 192 };
        let click = p(194, 140); // Pointer is on the other monitor from the handle.
        assert_eq!(dpi_at(click), 96);
        assert_eq!(
            doc.pick_with_dpi(click, clip(), dpi_at).unwrap().handle,
            Some(Handle::BottomRight)
        );
    }

    #[test]
    fn dragging_and_resizing_are_single_undoable_edits_and_do_not_drift() {
        let mut doc = rectangle();
        doc.begin_transform(
            ObjectHit {
                index: 0,
                handle: None,
            },
            p(70, 60),
        );
        doc.update_transform(p(90, 80), clip());
        doc.end_transform(p(100, 90), clip());
        assert_eq!(
            doc.selected_bounds().unwrap(),
            RECT {
                left: 70,
                top: 70,
                right: 170,
                bottom: 130
            }
        );
        doc.undo();
        assert_eq!(
            doc.marks[0].bounds(),
            RECT {
                left: 40,
                top: 40,
                right: 140,
                bottom: 100
            }
        );
        doc.begin_transform(
            ObjectHit {
                index: 0,
                handle: Some(Handle::BottomRight),
            },
            p(140, 100),
        );
        doc.end_transform(p(240, 160), clip());
        assert_eq!(
            doc.marks[0].bounds(),
            RECT {
                left: 40,
                top: 40,
                right: 240,
                bottom: 160
            }
        );
        doc.undo();
        assert_eq!(doc.marks[0].bounds().right, 140);
        doc.begin_transform(
            ObjectHit {
                index: 0,
                handle: None,
            },
            p(80, 60),
        );
        doc.update_transform(p(-900, -900), clip());
        doc.cancel_transform();
        assert_eq!(doc.marks[0].bounds().left, 40);
    }

    #[test]
    fn arrow_endpoints_can_be_adjusted_and_freehand_scales() {
        for tool in [Tool::Arrow, Tool::Pen] {
            let mut doc = Document {
                tool: Some(tool),
                ..Default::default()
            };
            doc.begin(p(40, 40), clip(), 96);
            doc.update(p(70, 60), clip());
            doc.end(p(140, 100), clip());
            let handle = if tool == Tool::Arrow {
                Handle::End
            } else {
                Handle::BottomRight
            };
            doc.begin_transform(
                ObjectHit {
                    index: 0,
                    handle: Some(handle),
                },
                p(140, 100),
            );
            doc.end_transform(p(250, 150), clip());
            assert_eq!(doc.marks[0].bounds().right, 250);
            doc.undo();
            assert_eq!(doc.marks[0].bounds().right, 140);
        }
    }

    #[test]
    fn text_reediting_cancel_resize_delete_and_style_changes_are_undoable() {
        let mut doc = Document::default();
        doc.add_text(p(30, 30), "原文".into(), Style::default());
        doc.begin_text_edit(0);
        doc.cancel_text_edit();
        assert_eq!(doc.text(0).unwrap().1, "原文");
        doc.begin_text_edit(0);
        doc.finish_text_edit(
            Some(0),
            p(30, 30),
            "修改后\n第二行".into(),
            Style::default(),
        );
        assert_eq!(doc.marks.len(), 1);
        doc.undo();
        assert_eq!(doc.text(0).unwrap().1, "原文");
        doc.selected = Some(0);
        doc.set_color(2);
        assert_eq!(doc.marks[0].style().color, 2);
        doc.undo();
        assert_eq!(doc.marks[0].style().color, 0);
        let before = doc.marks[0].bounds();
        doc.begin_transform(
            ObjectHit {
                index: 0,
                handle: Some(Handle::BottomRight),
            },
            p(before.right, before.bottom),
        );
        doc.end_transform(p(before.right * 2, before.bottom * 2), clip());
        assert!(doc.text(0).unwrap().2.font_pixels() > 24);
        doc.undo();
        assert_eq!(doc.text(0).unwrap().2.font_pixels(), 24);
        doc.selected = Some(0);
        doc.delete_selected();
        assert!(!doc.has_marks());
        doc.undo();
        assert_eq!(doc.text(0).unwrap().1, "原文");
    }

    #[test]
    fn cropped_objects_do_not_jump_on_selection_and_tiny_marks_resize_safely() {
        let mut doc = Document::default();
        doc.add_text(p(30, 30), "很长的中文标记".repeat(12), Style::default());
        doc.begin_transform(
            ObjectHit {
                index: 0,
                handle: None,
            },
            p(80, 40),
        );
        doc.end_transform(p(80, 40), clip());
        assert_eq!(doc.text(0).unwrap().0, p(30, 30));
        doc.tool = Some(Tool::Pen);
        doc.begin(p(399, 299), clip(), 96);
        doc.end(p(399, 299), clip());
        doc.begin_transform(
            ObjectHit {
                index: 1,
                handle: Some(Handle::BottomRight),
            },
            p(400, 300),
        );
        doc.end_transform(p(500, 500), clip());
        assert!(doc.marks[1].bounds().right <= 400);
    }

    #[test]
    fn reediting_hides_original_text_without_deleting_it_and_cancel_restores_pixels() -> Result<()>
    {
        let renderer = Renderer::new()?;
        let mut doc = Document::default();
        doc.add_text(p(20, 20), "原来的文字".into(), Style::default());
        let image = || CroppedImage {
            width: 300,
            height: 100,
            pixels: vec![255; 300 * 100 * 4],
        };
        let mut before = image();
        renderer.apply(&mut before, p(0, 0), &doc)?;
        doc.begin_text_edit(0);
        let mut editing = image();
        renderer.apply(&mut editing, p(0, 0), &doc)?;
        assert_eq!(editing.pixels, image().pixels);
        doc.cancel_text_edit();
        let mut restored = image();
        renderer.apply(&mut restored, p(0, 0), &doc)?;
        assert_eq!(restored.pixels, before.pixels);
        Ok(())
    }

    #[test]
    fn arrow_nudging_moves_selected_object_clamps_to_crop_and_is_undoable() {
        let mut doc = Document {
            tool: Some(Tool::Rectangle),
            ..Default::default()
        };
        doc.begin(p(40, 50), clip(), 96);
        doc.end(p(120, 110), clip());
        assert!(doc.nudge_selected(10, -5, clip()));
        assert_eq!(
            doc.selected_bounds().unwrap(),
            RECT {
                left: 50,
                top: 45,
                right: 130,
                bottom: 105
            }
        );
        assert!(doc.nudge_selected(-500, 0, clip()));
        assert_eq!(doc.selected_bounds().unwrap().left, clip().left);
        assert!(!doc.nudge_selected(-10, 0, clip()));
        doc.undo();
        assert_eq!(doc.marks[0].bounds().left, 50);
    }
}
