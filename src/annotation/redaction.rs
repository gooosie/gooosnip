//! Opaque replacement of sensitive pixels. Only the synthetic dust moves.
//! Intersecting boxes share a particle field, but remain independent marks.
//! A live draft previews just the newly covered pixels with a frosted blur.
//! On release those pixels fade into the union. Exports and OCR always use
//! the fully opaque union immediately, even during a drag or fade.
mod shape;
#[cfg(test)]
mod tests;

use self::shape::{Edge, Region, Shape};
use super::{CroppedImage, Document, Mark, PreviewOptions, Tool, POINT, RECT};
use crate::theme;
use std::f32::consts::{PI, TAU};

const CELL_LOGICAL: f32 = 16.0;
// Coprime cell periods keep worst-case full-screen work bounded while staying
// large enough (~304x208 logical px) to avoid noticeable tiling.
const PERIOD_X: i32 = 19;
const PERIOD_Y: i32 = 13;
const PARTICLES_PER_CELL: u32 = 108;
pub(crate) const FADE_IN_SECONDS: f32 = 0.34;

/// Optional uncropped desktop screen pixels surrounding the current crop,
/// allowing masks that touch the crop boundary to still read real outer context
/// (strictly outside every mask, never interior pixels).
#[derive(Clone, Copy)]
pub(crate) struct Backdrop<'a> {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) pixels: &'a [u8],
}

pub(super) fn pad_for_dpi(dpi: i32) -> i32 {
    let scale = dpi.clamp(96, 768) as f32 / 96.0;
    (2.0 * scale).ceil() as i32
}

impl Mark {
    pub(super) fn is_redaction(&self) -> bool {
        matches!(
            self,
            Self::Path {
                tool: Tool::Redact,
                ..
            }
        )
    }
}

enum Surface {
    /// Fast path for flat/uniform backgrounds (docs, chat bubbles, solid editors).
    Uniform { base: [u8; 3], inks: [[u8; 3]; 3] },
    /// Compact precomputed low-frequency boundary-interpolated background +
    /// 3-tone adaptive stardust palette for genuine gradients, splits, and photos.
    Field(Field),
}

struct Field {
    gw: usize,
    gh: usize,
    base: Vec<[u8; 3]>,
    inks: Vec<[[u8; 3]; 3]>,
}

impl Field {
    fn new(gw: usize, gh: usize, base: Vec<[u8; 3]>, prefer_dark: bool) -> Self {
        // Gradients repeat many rounded colours. Cache just this field's
        // palettes during construction, with an exact key check on collisions.
        let mut cache = [None; 256];
        let inks = base
            .iter()
            .map(|&color| {
                let [b, g, r] = color;
                let slot = &mut cache[usize::from(b ^ g.rotate_left(3) ^ r.rotate_left(6))];
                if let Some((key, inks)) = *slot {
                    if key == color {
                        return inks;
                    }
                }
                let inks = stardust_inks(color, prefer_dark);
                *slot = Some((color, inks));
                inks
            })
            .collect();
        Self { gw, gh, base, inks }
    }

    #[inline]
    fn cell_index(&self, x: usize, y: usize, w: usize, h: usize) -> usize {
        let gx = if self.gw == w { x } else { x * self.gw / w };
        let gy = if self.gh == h { y } else { y * self.gh / h };
        gy * self.gw + gx
    }
}

struct BlurPreview {
    // Expand only the horizontal axis once. The remaining interpolation and
    // crossfade operate on contiguous BGRA rows, including on large screens.
    stride: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl BlurPreview {
    fn blend_row(&self, dst: &mut [u8], x: usize, y: usize, h: usize, particles: u16) {
        let fy = (y * (self.height - 1) * 256) / (h - 1).max(1);
        let first = fy / 256;
        let second = (first + 1).min(self.height - 1);
        let ty = (fy % 256) as u16;
        let len = dst.len();
        let row = |i: usize| &self.pixels[i * self.stride + 4 * x..][..len];
        let a = row(first);
        let b = row(second);
        if particles == 0 && ty == 0 {
            dst.copy_from_slice(a);
            return;
        }
        for ((d, &top), &bottom) in dst.iter_mut().zip(a).zip(b) {
            let blur = (u16::from(top) * (256 - ty) + u16::from(bottom) * ty + 128) >> 8;
            *d = ((blur * (256 - particles) + u16::from(*d) * particles + 128) >> 8) as u8;
        }
    }
}

/// A preview affects only pixels that this stroke added to the union.
/// Its position is independent of the bounds of the final particle field.
struct Transition {
    region: Region,
    added: Shape,
    blur: BlurPreview,
    start: Option<f32>, // None while the mouse is down
}

impl Transition {
    fn paint(&self, pixels: &mut [u8], stride: usize, seconds: f32, animate_only: bool) {
        let r = self.region.rect;
        let w = (r.right - r.left) as usize;
        let h = (r.bottom - r.top) as usize;
        let rows = &mut pixels[r.top as usize * stride..r.bottom as usize * stride];
        if let Some(start) = self.start {
            let t = ((seconds - start) / FADE_IN_SECONDS).clamp(0.0, 1.0);
            if t >= 1.0 {
                return;
            }
            let particles = ((1.0 - (1.0 - t).powi(3)) * 256.0).round() as u16;
            for (y, row) in rows.chunks_exact_mut(stride).enumerate() {
                for span in self.added.row(y) {
                    let start = (r.left as usize + span.x.start) * 4;
                    self.blur.blend_row(
                        &mut row[start..start + span.x.len() * 4],
                        span.x.start,
                        y,
                        h,
                        particles,
                    );
                }
            }
        } else if !animate_only {
            // Draft pixels do not intersect committed particles, so the timer
            // never needs to blend them a second time.
            let radius = (7.5 * self.region.scale).min(w.min(h) as f32 * 0.34);
            let feather = 2.0 * self.region.scale;
            let edge = radius.max(feather).ceil() as usize;
            let mut blurred = vec![0; w * 4];
            for (y, row) in rows.chunks_exact_mut(stride).enumerate() {
                let row = &mut row[r.left as usize * 4..r.right as usize * 4];
                let dy = y.min(h - 1 - y) as f32 + 0.5;
                let spans = self.added.row(y);
                if spans.is_empty() {
                    continue;
                }
                for span in spans {
                    let a = span.x.start;
                    let b = span.x.end;
                    self.blur.blend_row(&mut blurred[a * 4..b * 4], a, y, h, 0);
                    let left = if dy < edge as f32 {
                        b
                    } else {
                        edge.clamp(a, b)
                    };
                    let right = w.saturating_sub(edge).clamp(left, b);
                    row[left * 4..right * 4].copy_from_slice(&blurred[left * 4..right * 4]);
                    for x in (a..left).chain(right..b) {
                        let amount = edge_amount(x, w, dy, radius, feather);
                        for c in x * 4..x * 4 + 3 {
                            row[c] = (row[c] as f32 * (1.0 - amount)
                                + blurred[c] as f32 * amount
                                + 0.5) as u8;
                        }
                        row[x * 4 + 3] = 255;
                    }
                }
            }
        }
    }
}

struct Mask {
    rect: RECT,
    world_origin: POINT,
    scale: f32,
    surface: Surface,
    shape: Shape,
}

impl Mask {
    fn background_at(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        let r = self.rect;
        if !(r.left..r.right).contains(&(x as i32)) || !(r.top..r.bottom).contains(&(y as i32)) {
            return None;
        }
        if !self.shape.contains(x - r.left as usize, y - r.top as usize) {
            return None;
        }
        Some(match &self.surface {
            Surface::Uniform { base, .. } => *base,
            Surface::Field(field) => {
                field.base[field.cell_index(
                    x - r.left as usize,
                    y - r.top as usize,
                    (r.right - r.left) as usize,
                    (r.bottom - r.top) as usize,
                )]
            }
        })
    }
}

// Within one frozen crop, even an off-screen box can affect edge sampling.
// Compare the entire layout, not just the visible component bounds.
#[derive(PartialEq)]
struct MaskLayout {
    protected: Vec<RECT>,
    regions: Vec<Region>,
    fallback: [u8; 3],
}

pub(crate) struct Redactions {
    stride: usize,
    layout: MaskLayout,
    masks: Vec<Mask>,
    transitions: Vec<Transition>,
}

impl Redactions {
    #[cfg(test)]
    pub(crate) fn new(doc: &Document, image: &CroppedImage, origin: POINT) -> Self {
        Self::new_with_backdrop(doc, image, origin, None)
    }

    pub(crate) fn new_with_backdrop(
        doc: &Document,
        image: &CroppedImage,
        origin: POINT,
        backdrop: Option<Backdrop<'_>>,
    ) -> Self {
        Self::prepare(
            doc,
            image,
            origin,
            0.0,
            PreviewOptions {
                backdrop,
                ..Default::default()
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_options(
        doc: &Document,
        image: &CroppedImage,
        origin: POINT,
        backdrop: Option<Backdrop<'_>>,
        fades: &[(usize, f32)],
        seconds: f32,
        allow_blur_preview: bool,
    ) -> Self {
        Self::prepare(
            doc,
            image,
            origin,
            seconds,
            PreviewOptions {
                backdrop,
                fades,
                allow_blur_preview,
                ..Default::default()
            },
        )
    }

    pub(super) fn prepare(
        doc: &Document,
        image: &CroppedImage,
        origin: POINT,
        seconds: f32,
        options: PreviewOptions<'_>,
    ) -> Self {
        let PreviewOptions {
            backdrop,
            fades,
            allow_blur_preview,
            previous,
        } = options;
        let mut regions = Vec::new();
        let mut changes = Vec::new();
        // Sampling can reach beyond the current crop. Keep the original desktop
        // bounds even for masks that are now entirely outside the visible image.
        let mut protected = Vec::new();
        for (mark_index, mark, is_draft) in doc
            .marks
            .iter()
            .enumerate()
            .map(|(i, m)| (Some(i), m, false))
            .chain(doc.draft.iter().map(|m| (None, m, true)))
        {
            let Mark::Path {
                tool: Tool::Redact,
                points,
                style,
            } = mark
            else {
                continue;
            };
            if points.len() < 2 || points[0].x == points[1].x || points[0].y == points[1].y {
                continue;
            }
            let bounds = mark.visual_bounds();
            // Preserve the previous background while dragging. Once the
            // stroke is committed (or on any export), protect its full extent.
            if !is_draft || !allow_blur_preview {
                protected.push(bounds);
            }
            let scale = style.dpi.clamp(96, 768) as f32 / 96.0;
            let rect = RECT {
                left: (bounds.left - origin.x).max(0),
                top: (bounds.top - origin.y).max(0),
                right: (bounds.right - origin.x).min(image.width),
                bottom: (bounds.bottom - origin.y).min(image.height),
            };
            if rect.left >= rect.right || rect.top >= rect.bottom {
                continue;
            }
            let fade_start = mark_index.and_then(|idx| {
                fades
                    .iter()
                    .rev()
                    .find(|(i, start)| *i == idx && seconds - *start < FADE_IN_SECONDS)
                    .map(|(_, start)| *start)
            });
            let mut region = Region {
                rect,
                scale,
                contributes: true,
            };
            if allow_blur_preview && (is_draft || fade_start.is_some()) {
                if let Some(added) = Shape::added(rect, &regions) {
                    changes.push((region, added, fade_start));
                } else {
                    region.contributes = false;
                }
                if is_draft {
                    continue;
                }
            } else {
                region.contributes = !shape::covered_by(rect, &regions);
            }
            regions.push(region);
        }

        let layout = MaskLayout {
            protected,
            regions,
            fallback: fallback_bg(),
        };
        // Move only opaque fields across preview revisions. A draft or fade
        // always gets fresh coverage and blur, even on a cache hit.
        let masks = match previous {
            Some(old) if allow_blur_preview && old.layout == layout => old.masks,
            _ => Self::build_masks(&layout, image, origin, backdrop),
        };
        let transitions = changes
            .into_iter()
            .map(|(region, added, start)| {
                let blur = build_blur(image, region.rect, region.scale, &added, &masks);
                Transition {
                    region,
                    added,
                    start,
                    blur,
                }
            })
            .collect();
        Self {
            stride: image.width as usize * 4,
            layout,
            masks,
            transitions,
        }
    }

    fn build_masks(
        layout: &MaskLayout,
        image: &CroppedImage,
        origin: POINT,
        backdrop: Option<Backdrop<'_>>,
    ) -> Vec<Mask> {
        let mut masks = Vec::new();
        for group in shape::components(layout.regions.clone()) {
            let rect = shape::bounds(&group);
            // Use the largest contributing box's DPI for the whole component.
            let scale = group
                .iter()
                .max_by_key(|m| {
                    let r = m.rect;
                    (
                        i64::from(r.right - r.left) * i64::from(r.bottom - r.top),
                        m.scale.to_bits(),
                    )
                })
                .unwrap()
                .scale;
            let mut shape = Shape::union(rect, &group);
            let edges = shape.outline();
            let surface = build_surface(image, origin, rect, scale, layout, backdrop, &edges);
            shape.feather(&edges, scale);
            masks.push(Mask {
                rect,
                world_origin: POINT {
                    x: origin.x + rect.left,
                    y: origin.y + rect.top,
                },
                scale,
                surface,
                shape,
            });
        }
        masks
    }

    pub(crate) fn animated_rects(&self) -> impl Iterator<Item = RECT> + '_ {
        self.masks.iter().map(|m| m.rect)
    }

    pub(crate) fn has_animated_particles(&self) -> bool {
        !self.masks.is_empty()
    }

    /// Send a clean blank area to the recognizer, without any particle noise.
    pub(crate) fn blank_for_ocr(&self, image: &mut CroppedImage) {
        for mask in &self.masks {
            let r = mask.rect;
            let w = (r.right - r.left) as usize;
            let h = (r.bottom - r.top) as usize;
            for (y, row) in self.rows(&mut image.pixels, r).enumerate() {
                for span in mask.shape.row(y) {
                    let data = &mut row[span.x.start * 4..span.x.end * 4];
                    match &mask.surface {
                        Surface::Uniform { base, .. } => {
                            let bg = [base[0], base[1], base[2], 255];
                            for pixel in data.chunks_exact_mut(4) {
                                pixel.copy_from_slice(&bg);
                            }
                        }
                        Surface::Field(field) => {
                            for (x, pixel) in data.chunks_exact_mut(4).enumerate() {
                                let b = field.base[field.cell_index(x + span.x.start, y, w, h)];
                                pixel.copy_from_slice(&[b[0], b[1], b[2], 255]);
                            }
                        }
                    }
                }
            }
        }
    }

    fn rows<'a>(&self, pixels: &'a mut [u8], r: RECT) -> impl Iterator<Item = &'a mut [u8]> {
        pixels[r.top as usize * self.stride..r.bottom as usize * self.stride]
            .chunks_exact_mut(self.stride)
            .map(move |row| &mut row[r.left as usize * 4..r.right as usize * 4])
    }

    /// Cover each pixel of the union once, including the particle-free corners.
    pub(crate) fn paint(&self, pixels: &mut [u8], seconds: f32) {
        self.paint_inner(pixels, seconds, false);
    }

    /// The timer only updates committed particles and active transitions.
    pub(crate) fn animate_paint(&self, pixels: &mut [u8], seconds: f32) {
        self.paint_inner(pixels, seconds, true);
    }

    fn paint_inner(&self, pixels: &mut [u8], seconds: f32, animate_only: bool) {
        // Full periodic fields depend only on DPI and time. Share them within
        // this frame, keeping small regions local to avoid computing unused dust.
        let mut tiles = std::collections::HashMap::new();
        for mask in &self.masks {
            let r = mask.rect;
            let w = (r.right - r.left) as usize;
            let h = (r.bottom - r.top) as usize;
            let local;
            let (dust, offset_x, offset_y) = if mask.use_tile(w, h) {
                let tile = tiles
                    .entry(mask.scale.to_bits())
                    .or_insert_with(|| mask.dust_field(w, h, seconds, true));
                let x = mask.world_origin.x.rem_euclid(tile.stride as i32) as usize;
                let y = mask.world_origin.y.rem_euclid(tile.height as i32) as usize;
                (&*tile, x, y)
            } else {
                local = mask.dust_field(w, h, seconds, false);
                (&local, 0, 0)
            };
            mask.paint_particles(pixels, self.stride, dust, (offset_x, offset_y));
        }
        for transition in &self.transitions {
            transition.paint(pixels, self.stride, seconds, animate_only);
        }
    }
}

impl Mask {
    fn paint_particles(
        &self,
        pixels: &mut [u8],
        stride: usize,
        dust: &DustField,
        (offset_x, offset_y): (usize, usize),
    ) {
        let r = self.rect;
        let w = (r.right - r.left) as usize;
        let h = (r.bottom - r.top) as usize;
        let radius = (7.5 * self.scale).min(w.min(h) as f32 * 0.34);
        let feather = 3.2 * self.scale;
        // The interior of a flat, opaque mask repeats exactly. Shade at
        // most one period in each direction, then copy already opaque BGRA.
        // Never copy the feathered edges into the interior or across masks.
        let repeat = matches!(self.surface, Surface::Uniform { .. });
        let edge = radius.max(feather).ceil() as usize;
        let columns: Vec<_> = match &self.surface {
            Surface::Field(field) => (0..w).map(|x| x * field.gw / w).collect(),
            Surface::Uniform { .. } => Vec::new(),
        };
        let draw_band = |pixels: &mut [u8], first_y: usize| {
            for local_y in 0..pixels.len() / stride {
                let y = first_y + local_y;
                let start = local_y * stride + r.left as usize * 4;
                let end = start + w * 4;
                let inner_row = y >= edge && y + edge < h;
                if repeat && self.shape.rectangular() && inner_row && y >= edge + dust.height {
                    let step = dust.height * stride;
                    pixels.copy_within(start - step..end - step, start);
                    continue;
                }
                let row = &mut pixels[start..end];
                let dy = y.min(h - 1 - y) as f32 + 0.5;
                let dust_y = (offset_y + y) % dust.height * dust.stride;
                let levels = &dust.buf[dust_y..dust_y + dust.stride];
                let field_row = match &self.surface {
                    Surface::Field(f) => y * f.gh / h * f.gw,
                    Surface::Uniform { .. } => 0,
                };
                let shade = |part: &mut [u8], from: usize, gain: &[u8]| {
                    let mut tx = (offset_x + from) % dust.stride;
                    for (i, pixel) in part.chunks_exact_mut(4).enumerate() {
                        let x = from + i;
                        let raw = levels[tx];
                        tx += 1;
                        if tx == dust.stride {
                            tx = 0;
                        }
                        let (base, inks) = match &self.surface {
                            Surface::Uniform { base, inks } => (*base, *inks),
                            Surface::Field(f) => {
                                let cell = field_row + columns[x];
                                (f.base[cell], f.inks[cell])
                            }
                        };
                        let lvs = if !gain.is_empty() {
                            let g = gain[i];
                            if g == 255 {
                                raw
                            } else {
                                raw.map(|v| (u16::from(v) * u16::from(g) / 255) as u8)
                            }
                        } else if inner_row && x >= edge && x + edge < w {
                            raw
                        } else {
                            let factor = edge_amount(x, w, dy, radius, feather);
                            raw.map(|v| (v as f32 * factor) as u8)
                        };
                        let color = blend3(base, inks, lvs);
                        pixel.copy_from_slice(&[color[0], color[1], color[2], 255]);
                    }
                };
                for span in self.shape.row(y) {
                    let from = span.x.start;
                    let len = span.x.len();
                    let part = &mut row[from * 4..span.x.end * 4];
                    let gain = &span.gain;
                    // A notch in the outline can feather the middle of a
                    // span. Only tile across a truly uniform interior.
                    if repeat
                        && len > edge * 2 + dust.stride
                        && (gain.is_empty() || gain[edge..len - edge].iter().all(|&g| g == 255))
                    {
                        let first_end = edge + dust.stride;
                        shade(&mut part[..first_end * 4], from, gain);
                        let right = len - edge;
                        let mut filled = first_end;
                        while filled < right {
                            let count = (filled - edge).min(right - filled);
                            part.copy_within(edge * 4..(edge + count) * 4, filled * 4);
                            filled += count;
                        }
                        shade(
                            &mut part[right * 4..],
                            from + right,
                            gain.get(right..).unwrap_or_default(),
                        );
                    } else {
                        shade(part, from, gain);
                    }
                }
            }
        };
        let rows = &mut pixels[r.top as usize * stride..r.bottom as usize * stride];
        // Only large gradients need independent strips. Flat masks reuse
        // prior rows, and small masks cost less than scheduling a worker.
        if repeat || w * h < 1_000_000 {
            draw_band(rows, 0);
            return;
        }
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(6)
            .min((w * h).div_ceil(1_000_000));
        let band = h.div_ceil(workers);
        let complete = std::thread::scope(|scope| {
            let mut parts = rows.chunks_mut(stride * band);
            let first = parts.next().unwrap();
            for (i, part) in parts.enumerate() {
                if std::thread::Builder::new()
                    .spawn_scoped(scope, move || draw_band(part, (i + 1) * band))
                    .is_err()
                {
                    return false;
                }
            }
            draw_band(first, 0);
            true
        });
        if !complete {
            // Threads may be unavailable. All started workers have joined,
            // so we can safely repaint the complete opaque mask in place.
            draw_band(rows, 0);
        }
    }
}

/// Fast downsampled separable 2-pass frosted blur used only during live dragging
/// and the brief post-release fade-in transition.
fn build_blur(
    image: &CroppedImage,
    rect: RECT,
    scale: f32,
    added: &Shape,
    masks: &[Mask],
) -> BlurPreview {
    // Only read pixels in newly covered spans. Reuse the synthetic background
    // for fully covered cells before filtering, never the old source pixels.
    let previous: Vec<_> = masks
        .iter()
        .filter(|m| !added.rectangular() && shape::intersects(m.rect, rect))
        .collect();
    let w = (rect.right - rect.left) as usize;
    let h = (rect.bottom - rect.top) as usize;
    let bw = w.clamp(1, 192);
    let bh = h.clamp(1, 192);
    let mut cur = vec![[0.0f32; 3]; bw * bh];
    let mut tmp = vec![[0.0f32; 3]; bw * bh];
    let stride = image.width as usize * 4;
    let mut sums = vec![[0u32; 4]; bw];
    let bounds: Vec<_> = (0..=bw).map(|i| i * w / bw).collect();
    for by in 0..bh {
        let y0 = by * h / bh;
        let y1 = (by + 1) * h / bh;
        sums.fill([0; 4]);
        for y in y0..y1 {
            let offset = (rect.top as usize + y) * stride + rect.left as usize * 4;
            let row = &image.pixels[offset..offset + w * 4];
            for span in added.row(y) {
                // Invert floor(i * w / bw) once per run, including uneven bins.
                let mut x = span.x.start;
                let mut bx = ((x + 1) * bw - 1) / w;
                while x < span.x.end {
                    let end = span.x.end.min(bounds[bx + 1]);
                    let sum = &mut sums[bx];
                    for p in row[x * 4..end * 4].chunks_exact(4) {
                        sum[0] += u32::from(p[0]);
                        sum[1] += u32::from(p[1]);
                        sum[2] += u32::from(p[2]);
                    }
                    sum[3] += (end - x) as u32;
                    x = end;
                    bx += 1;
                }
            }
        }
        for (bx, &[b, g, r, count]) in sums.iter().enumerate() {
            cur[by * bw + bx] = if count == 0 {
                let sx = rect.left as usize + (bounds[bx] + bounds[bx + 1]) / 2;
                let sy = rect.top as usize + (y0 + y1) / 2;
                previous
                    .iter()
                    .find_map(|m| m.background_at(sx, sy))
                    .unwrap_or_else(fallback_bg)
                    .map(f32::from)
            } else {
                let inv = 1.0 / count as f32;
                [b, g, r].map(|v| v as f32 * inv)
            };
        }
    }

    let rad_x = ((7.5 * scale) * bw as f32 / w as f32)
        .round()
        .clamp(3.0, 14.0) as usize;
    let rad_y = ((7.5 * scale) * bh as f32 / h as f32)
        .round()
        .clamp(3.0, 14.0) as usize;

    for _ in 0..2 {
        // Horizontal sliding box blur.
        let win_x = (rad_x * 2 + 1) as f32;
        for y in 0..bh {
            let row = y * bw;
            let mut sum = [0.0f32; 3];
            for k in -(rad_x as i32)..=(rad_x as i32) {
                let sx = k.clamp(0, bw as i32 - 1) as usize;
                let p = cur[row + sx];
                sum[0] += p[0];
                sum[1] += p[1];
                sum[2] += p[2];
            }
            for x in 0..bw {
                tmp[row + x] = [sum[0] / win_x, sum[1] / win_x, sum[2] / win_x];
                let x_out = (x as i32 - rad_x as i32).clamp(0, bw as i32 - 1) as usize;
                let x_in = (x as i32 + rad_x as i32 + 1).clamp(0, bw as i32 - 1) as usize;
                let p_out = cur[row + x_out];
                let p_in = cur[row + x_in];
                sum[0] += p_in[0] - p_out[0];
                sum[1] += p_in[1] - p_out[1];
                sum[2] += p_in[2] - p_out[2];
            }
        }
        // Vertical sliding box blur.
        let win_y = (rad_y * 2 + 1) as f32;
        for x in 0..bw {
            let mut sum = [0.0f32; 3];
            for k in -(rad_y as i32)..=(rad_y as i32) {
                let sy = k.clamp(0, bh as i32 - 1) as usize;
                let p = tmp[sy * bw + x];
                sum[0] += p[0];
                sum[1] += p[1];
                sum[2] += p[2];
            }
            for y in 0..bh {
                cur[y * bw + x] = [sum[0] / win_y, sum[1] / win_y, sum[2] / win_y];
                let y_out = (y as i32 - rad_y as i32).clamp(0, bh as i32 - 1) as usize;
                let y_in = (y as i32 + rad_y as i32 + 1).clamp(0, bh as i32 - 1) as usize;
                let p_out = tmp[y_out * bw + x];
                let p_in = tmp[y_in * bw + x];
                sum[0] += p_in[0] - p_out[0];
                sum[1] += p_in[1] - p_out[1];
                sum[2] += p_in[2] - p_out[2];
            }
        }
    }

    let mut pixels = Vec::with_capacity(w * bh * 4);
    for row in cur.chunks_exact(bw) {
        for x in 0..w {
            let fx = x * (bw - 1) * 256 / (w - 1).max(1);
            let left = fx / 256;
            let right = (left + 1).min(bw - 1);
            let t = (fx % 256) as f32 / 256.0;
            for c in 0..3 {
                pixels.push((row[left][c] * (1.0 - t) + row[right][c] * t).round() as u8);
            }
            pixels.push(255);
        }
    }
    BlurPreview {
        stride: w * 4,
        height: bh,
        pixels,
    }
}

struct DustField {
    buf: Vec<[u8; 3]>,
    stride: usize,
    height: usize,
}

#[inline]
fn blend3(mut base: [u8; 3], inks: [[u8; 3]; 3], lvs: [u8; 3]) -> [u8; 3] {
    // Composite mid-depth, then primary, then glint. The largest possible
    // numerator is 255 * 255 + 127, so 16-bit arithmetic is sufficient.
    for idx in [1, 0, 2] {
        let lv = u16::from(lvs[idx]);
        for (dst, ink) in base.iter_mut().zip(inks[idx]) {
            *dst = ((u16::from(*dst) * (255 - lv) + u16::from(ink) * lv + 127) / 255) as u8;
        }
    }
    base
}

#[inline]
fn edge_amount(x: usize, w: usize, dy: f32, radius: f32, feather: f32) -> f32 {
    let dx = x.min(w - 1 - x) as f32 + 0.5;
    let edge = if dx.max(dy) < radius {
        radius - ((radius - dx).powi(2) + (radius - dy).powi(2)).sqrt()
    } else {
        dx.min(dy)
    };
    let s = (edge / feather).clamp(0.0, 1.0);
    // Smoothstep S-curve makes particles bloom gently inward from the rounded edge.
    s * s * (3.0 - 2.0 * s)
}

#[inline]
fn luma_u32(p: [u8; 3]) -> u32 {
    29 * u32::from(p[0]) + 150 * u32::from(p[1]) + 77 * u32::from(p[2])
}

#[inline]
fn color_diff(a: [u8; 3], b: [u8; 3]) -> i32 {
    a[0].abs_diff(b[0]) as i32 + a[1].abs_diff(b[1]) as i32 + a[2].abs_diff(b[2]) as i32
}

/// Robust colour medoid: picks the real sample pixel with the smallest total
/// truncated L1 colour distance to all other samples (tie-breaking toward lower
/// chroma). Unlike per-channel or luminance medians, it never picks a
/// mid-luminance ClearType red/orange/yellow fringe sitting between dark text
/// and a light background.
fn robust_mode(samples: &[[u8; 3]]) -> [u8; 3] {
    const CAP: i32 = 42;
    let mut best = samples[0];
    let mut best_cost = i32::MAX;
    let mut best_chroma = u8::MAX;
    for &cand in samples {
        let mut cost = 0i32;
        for &other in samples {
            cost += color_diff(cand, other).min(CAP);
        }
        let ch = chroma(cand);
        if cost < best_cost || (cost == best_cost && ch < best_chroma) {
            best = cand;
            best_cost = cost;
            best_chroma = ch;
        }
    }
    best
}

fn dominant_color(samples: &[[u8; 3]]) -> [u8; 3] {
    const CAP: i32 = 42;
    let step = (samples.len() / 96).max(1);
    let mut best = samples[0];
    let mut best_cost = i64::MAX;
    let mut best_chroma = u8::MAX;
    for &cand in samples.iter().step_by(step) {
        let mut cost = 0i64;
        for &other in samples {
            cost += i64::from(color_diff(cand, other).min(CAP));
        }
        let ch = chroma(cand);
        if cost < best_cost || (cost == best_cost && ch < best_chroma) {
            best = cand;
            best_cost = cost;
            best_chroma = ch;
        }
    }
    best
}

fn fallback_bg() -> [u8; 3] {
    let s = theme::palette().surface;
    [s.b, s.g, s.r]
}

struct BoundarySample {
    x: f32,
    y: f32,
    color: [u8; 3],
    normal: (i32, i32),
}

fn ramp(value: f32, low: f32, high: f32) -> f32 {
    let t = ((value - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// The underlying colours vary slowly. Evaluate the expensive distance
// weights on a small lattice, then interpolate at the normal field resolution.
fn contour_field(
    contour: &[BoundarySample],
    (w, h): (usize, usize),
    (gw, gh): (usize, usize),
    soft: f32,
) -> Vec<[u8; 3]> {
    let nx = gw.min(32);
    let ny = gh.min(32);
    let mut samples = Vec::with_capacity(nx * ny);
    let position = |i, n: usize, grid, size| {
        let cell = i as f32 * (grid - 1) as f32 / (n - 1).max(1) as f32;
        (cell + 0.5) * size as f32 / grid as f32
    };
    for iy in 0..ny {
        let y = position(iy, ny, gh, h);
        for ix in 0..nx {
            let x = position(ix, nx, gw, w);
            let mut sum = [0.0; 3];
            let mut total = 0.0;
            for sample in contour {
                let dx = sample.x - x;
                let dy = sample.y - y;
                let d2 = dx * dx + dy * dy + soft * soft;
                let weight = 1.0 / (d2 * d2);
                total += weight;
                for (acc, channel) in sum.iter_mut().zip(sample.color) {
                    *acc += f32::from(channel) * weight;
                }
            }
            samples.push(sum.map(|v| v / total));
        }
    }
    let axis = |i, n: usize, grid: usize| {
        let t = i as f32 * (n - 1) as f32 / (grid - 1).max(1) as f32;
        let lo = t as usize;
        (lo, (lo + 1).min(n - 1), t - lo as f32)
    };
    let columns: Vec<_> = (0..gw).map(|x| axis(x, nx, gw)).collect();
    let mut base = Vec::with_capacity(gw * gh);
    for y in 0..gh {
        let (top, bottom, ty) = axis(y, ny, gh);
        for &(left, right, tx) in &columns {
            base.push(std::array::from_fn(|c| {
                let row = |iy: usize| {
                    samples[iy * nx + left][c] * (1.0 - tx) + samples[iy * nx + right][c] * tx
                };
                (row(top) * (1.0 - ty) + row(bottom) * ty).round() as u8
            }));
        }
    }
    base
}

fn build_surface(
    image: &CroppedImage,
    origin: POINT,
    rect: RECT,
    scale: f32,
    layout: &MaskLayout,
    backdrop: Option<Backdrop<'_>>,
    edges: &[Edge],
) -> Surface {
    let w = (rect.right - rect.left) as usize;
    let h = (rect.bottom - rect.top) as usize;
    let gw = w.clamp(1, 128);
    let gh = h.clamp(1, 128);

    // Read a pixel strictly outside ALL masks. When a backdrop is provided,
    // coordinates outside the crop still see the real surrounding desktop pixels.
    let read_pixel = |x: i32, y: i32| -> Option<[u8; 3]> {
        let sx = origin.x + x;
        let sy = origin.y + y;
        if layout
            .protected
            .iter()
            .any(|r| sx >= r.left && sx < r.right && sy >= r.top && sy < r.bottom)
        {
            return None;
        }
        if x >= 0 && y >= 0 && x < image.width && y < image.height {
            let i = (y as usize * image.width as usize + x as usize) * 4;
            let p = &image.pixels[i..i + 3];
            return Some([p[0], p[1], p[2]]);
        }
        if let Some(bg) = backdrop {
            if sx >= 0 && sy >= 0 && sx < bg.width && sy < bg.height {
                let i = (sy as usize * bg.width as usize + sx as usize) * 4;
                let p = &bg.pixels[i..i + 3];
                return Some([p[0], p[1], p[2]]);
            }
        }
        None
    };

    // Sample a short 4px outward strip using robust colour medoid so 1px dark
    // borders and ClearType subpixel fringes are rejected without pulling in
    // distant unrelated icons or picking mid-luminance red/orange fringes.
    let depth = (4.0 * scale).round().clamp(4.0, 5.0) as i32;
    let read_band = |x: i32, y: i32, dx: i32, dy: i32| -> Option<[u8; 3]> {
        let mut samples = [[0u8; 3]; 5];
        let mut count = 0usize;
        for step in 1..=depth {
            if let Some(p) = read_pixel(x + dx * step, y + dy * step) {
                samples[count] = p;
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        Some(robust_mode(&samples[..count]))
    };

    // For irregular unions sample the real boundary (including holes).
    // Space samples by arc length to bound work independently of box count.
    let mut contour = Vec::new();
    let perimeter: usize = edges.iter().map(|e| e.along.len()).sum();
    let step = perimeter.div_ceil(256).max(1);
    let mut offset = step / 2;
    for e in edges {
        while offset < e.along.len() {
            let along = e.along.start + offset;
            let (x, y, dx, dy) = if e.vertical {
                (e.fixed, along, e.normal, 0)
            } else {
                (along, e.fixed, 0, e.normal)
            };
            if let Some(p) = read_band(rect.left + x as i32, rect.top + y as i32, dx, dy) {
                contour.push(BoundarySample {
                    x: x as f32 + 0.5,
                    y: y as f32 + 0.5,
                    color: p,
                    normal: (dx, dy),
                });
            }
            offset += step;
        }
        offset -= e.along.len();
    }

    let (cols, rows) = if edges.is_empty() { (gw, gh) } else { (0, 0) };
    let raw_top: Vec<Option<[u8; 3]>> = (0..cols)
        .map(|gx| {
            let x = rect.left + ((gx * w + w / 2) / gw).min(w - 1) as i32;
            read_band(x, rect.top, 0, -1)
        })
        .collect();
    let raw_bot: Vec<Option<[u8; 3]>> = (0..cols)
        .map(|gx| {
            let x = rect.left + ((gx * w + w / 2) / gw).min(w - 1) as i32;
            read_band(x, rect.bottom - 1, 0, 1)
        })
        .collect();
    let raw_lft: Vec<Option<[u8; 3]>> = (0..rows)
        .map(|gy| {
            let y = rect.top + ((gy * h + h / 2) / gh).min(h - 1) as i32;
            read_band(rect.left, y, -1, 0)
        })
        .collect();
    let raw_rgt: Vec<Option<[u8; 3]>> = (0..rows)
        .map(|gy| {
            let y = rect.top + ((gy * h + h / 2) / gh).min(h - 1) as i32;
            read_band(rect.right - 1, y, 1, 0)
        })
        .collect();

    // Build perimeter consensus weighted by physical edge span so a tiny red/yellow
    // icon or avatar on one short side cannot overpower a clean surrounding page.
    let mut all_pixels: Vec<_> = contour.iter().map(|s| s.color).collect();
    let h_weight = (w / gw).max(1);
    let v_weight = (h / gh).max(1);
    for (raw, weight) in [
        (&raw_top, h_weight),
        (&raw_bot, h_weight),
        (&raw_lft, v_weight),
        (&raw_rgt, v_weight),
    ] {
        for p in raw.iter().flatten() {
            for _ in 0..weight.min(4) {
                all_pixels.push(*p);
            }
        }
    }
    if all_pixels.is_empty() {
        let base = layout.fallback;
        let prefer_dark = (luma_u32(base) as f32 / 256.0) < 128.0;
        return Surface::Uniform {
            base,
            inks: stardust_inks(base, prefer_dark),
        };
    }

    // Find the dominant real pixel colour across the perimeter (robust colour
    // medoid, refined by averaging inliers within a tight radius).
    let rough = dominant_color(&all_pixels);
    let mut inlier_sum = [0u64; 3];
    let mut all_sum = [0u64; 3];
    let mut inlier_count = 0usize;
    for &p in &all_pixels {
        all_sum[0] += u64::from(p[0]);
        all_sum[1] += u64::from(p[1]);
        all_sum[2] += u64::from(p[2]);
        if color_diff(p, rough) <= 36 {
            inlier_sum[0] += u64::from(p[0]);
            inlier_sum[1] += u64::from(p[1]);
            inlier_sum[2] += u64::from(p[2]);
            inlier_count += 1;
        }
    }
    let consensus: [u8; 3] = if inlier_count > 0 {
        std::array::from_fn(|c| (inlier_sum[c] / inlier_count as u64) as u8)
    } else {
        rough
    };
    let perimeter_mean: [u8; 3] =
        std::array::from_fn(|c| (all_sum[c] / all_pixels.len() as u64) as u8);
    let perimeter_luma = luma_u32(consensus) as f32 / 256.0;
    let prefer_dark = perimeter_luma < 128.0;

    // A sidebar persists on opposing edges, unlike an isolated badge. Ease
    // between flat and varied backgrounds rather than swapping algorithms
    // when a single pixel changes the proportion of the dominant colour.
    let share = inlier_count as f32 / all_pixels.len() as f32;
    let mut sides = [0usize; 4];
    if share > 0.5 && inlier_count < all_pixels.len() {
        let contrasting =
            |p| chroma(p) <= 64 && luma_u32(p).abs_diff(luma_u32(consensus)) >= 48 * 256;
        for (count, edge) in sides
            .iter_mut()
            .zip([&raw_top, &raw_bot, &raw_lft, &raw_rgt])
        {
            *count = edge.iter().flatten().filter(|&&p| contrasting(p)).count();
        }
        for sample in &contour {
            let side = match sample.normal {
                (0, -1) => 0,
                (0, 1) => 1,
                (-1, 0) => 2,
                _ => 3,
            };
            sides[side] += usize::from(contrasting(sample.color));
        }
    }
    let opposing = sides[0].min(sides[1]).max(sides[2].min(sides[3]));
    let split = ramp(opposing as f32, 1.0, 5.0) * ramp(share, 0.50, 0.68);
    let flat = ramp(share, 0.62, 0.78) * (1.0 - split);
    if flat == 1.0 {
        return Surface::Uniform {
            base: consensus,
            inks: stardust_inks(consensus, prefer_dark),
        };
    }
    let finish = |mut base: Vec<[u8; 3]>| {
        if flat > 0.0 {
            for p in &mut base {
                *p = lerp_bgr(*p, consensus, flat);
            }
        }
        Surface::Field(Field::new(gw, gh, base, prefer_dark))
    };

    let chromatic_count = all_pixels.iter().filter(|&&p| chroma(p) > 42).count();
    let mostly_neutral = chromatic_count * 100 < all_pixels.len() * 22;

    if !contour.is_empty() {
        // Blend nearby exterior colours into one low-frequency field. No
        // original pixels from inside any redaction enter this calculation.
        for sample in &mut contour {
            let p = &mut sample.color;
            if mostly_neutral && chroma(*p) > 48 {
                *p = lerp_bgr(*p, consensus, 0.875);
            }
        }
        let soft = (8.0 * scale).max(w.min(h) as f32 * 0.08);
        return finish(contour_field(&contour, (w, h), (gw, gh), soft));
    }

    // Rectangles only need four filtered side lookups per cell, even on a
    // high-contrast split. Narrow the filter to retain the smaller side.
    let top = sanitize_edge(&raw_top, consensus, mostly_neutral, split);
    let bot = sanitize_edge(&raw_bot, consensus, mostly_neutral, split);
    let lft = sanitize_edge(&raw_lft, consensus, mostly_neutral, split);
    let rgt = sanitize_edge(&raw_rgt, consensus, mostly_neutral, split);

    // Calm, low-frequency boundary interpolation: outer rims stay seamless while
    // the interior gently relaxes toward the perimeter anchor so busy photos never
    // create a "blurred silhouette" optical illusion.
    let mut base = vec![[0u8; 3]; gw * gh];
    let scale_x = w as f32 / gw as f32;
    let scale_y = h as f32 / gh as f32;
    let soft = (16.0 * scale).max(w.min(h) as f32 * 0.28) * (1.0 - split * 0.65);
    let calm_anchor = lerp_bgr(consensus, perimeter_mean, 0.55);
    let half_w = (w as f32 * 0.5).max(1.0);
    let half_h = (h as f32 * 0.5).max(1.0);
    for gy in 0..gh {
        let y = (gy as f32 + 0.5) * scale_y;
        let d_top = y + soft;
        let d_bot = (h as f32 - y) + soft;
        let w_top = if top.is_some() {
            1.0 / (d_top * d_top)
        } else {
            0.0
        };
        let w_bot = if bot.is_some() {
            1.0 / (d_bot * d_bot)
        } else {
            0.0
        };
        let ny = y.min(h as f32 - y) / half_h;
        let lp = lft.as_ref().map(|e| e[gy]).unwrap_or([0.0; 3]);
        let rp = rgt.as_ref().map(|e| e[gy]).unwrap_or([0.0; 3]);
        for gx in 0..gw {
            let x = (gx as f32 + 0.5) * scale_x;
            let d_lft = x + soft;
            let d_rgt = (w as f32 - x) + soft;
            let w_lft = if lft.is_some() {
                1.0 / (d_lft * d_lft)
            } else {
                0.0
            };
            let w_rgt = if rgt.is_some() {
                1.0 / (d_rgt * d_rgt)
            } else {
                0.0
            };
            let tp = top.as_ref().map(|e| e[gx]).unwrap_or([0.0; 3]);
            let bp = bot.as_ref().map(|e| e[gx]).unwrap_or([0.0; 3]);
            let w_sum = w_top + w_bot + w_lft + w_rgt;
            let nx = x.min(w as f32 - x) / half_w;
            let interior = (nx.min(ny) * 1.4).clamp(0.0, 1.0);
            let pull = interior * interior * (3.0 - 2.0 * interior) * 0.42 * (1.0 - split);
            let b: [u8; 3] = std::array::from_fn(|c| {
                let edge_v =
                    (w_top * tp[c] + w_bot * bp[c] + w_lft * lp[c] + w_rgt * rp[c]) / w_sum;
                let v = edge_v * (1.0 - pull) + f32::from(calm_anchor[c]) * pull;
                v.round().clamp(0.0, 255.0) as u8
            });
            base[gy * gw + gx] = b;
        }
    }
    finish(base)
}

/// Fill any gaps masked by neighbouring redactions, then apply a 1D robust
/// colour medoid (rejecting ClearType fringes and stray ink without inventing
/// false hues) and a light box smooth.
fn sanitize_edge(
    raw: &[Option<[u8; 3]>],
    consensus: [u8; 3],
    mostly_neutral: bool,
    split: f32,
) -> Option<Vec<[f32; 3]>> {
    let n = raw.len();
    if !raw.iter().any(Option::is_some) {
        return None;
    }
    let mut filled = vec![[0u8; 3]; n];
    let mut dist = vec![usize::MAX; n];
    let mut last: Option<(usize, [u8; 3])> = None;
    for i in 0..n {
        if let Some(p) = raw[i] {
            last = Some((i, p));
            filled[i] = p;
            dist[i] = 0;
        } else if let Some((pos, p)) = last {
            filled[i] = p;
            dist[i] = i - pos;
        }
    }
    last = None;
    for i in (0..n).rev() {
        if let Some(p) = raw[i] {
            last = Some((i, p));
        } else if let Some((pos, p)) = last {
            let d = pos - i;
            if d < dist[i] {
                filled[i] = p;
            }
        }
    }

    // 1D robust colour medoid rejects stray ink & ClearType fringes cleanly.
    let med_r = (n / 8).clamp(2, 8).min(n.saturating_sub(1));
    let mut med = vec![[0.0f32; 3]; n];
    for (i, slot) in med.iter_mut().enumerate() {
        let lo = i.saturating_sub(med_r);
        let hi = (i + med_r).min(n - 1);
        let mut p = robust_mode(&filled[lo..=hi]);
        // When >= 78% of the surrounding perimeter is neutral, strongly neutralize
        // isolated high-chroma icons/badges so they cannot bleed red or yellow.
        if mostly_neutral && chroma(p) > 48 {
            p = std::array::from_fn(|c| {
                ((u16::from(p[c]) + u16::from(consensus[c]) * 7) / 8) as u8
            });
        }
        *slot = [f32::from(p[0]), f32::from(p[1]), f32::from(p[2])];
    }

    // Two-pass broad box smooth keeps gradients silky while eliminating sharp
    // exterior edge contrast that could project fake silhouettes inward.
    let broad = (n / 3).clamp(4, 24);
    let narrow = (n / 16).clamp(2, 8);
    let smooth_r = (broad - ((broad - narrow) as f32 * split).round() as usize).min(n - 1);
    let mut cur = med;
    let mut next = vec![[0.0f32; 3]; n];
    for _ in 0..2 {
        for (i, slot) in next.iter_mut().enumerate() {
            let lo = i.saturating_sub(smooth_r);
            let hi = (i + smooth_r).min(n - 1);
            let cnt = (hi - lo + 1) as f32;
            let mut s = [0.0f32; 3];
            for p in &cur[lo..=hi] {
                s[0] += p[0];
                s[1] += p[1];
                s[2] += p[2];
            }
            *slot = [s[0] / cnt, s[1] / cnt, s[2] / cnt];
        }
        std::mem::swap(&mut cur, &mut next);
    }
    Some(cur)
}

#[inline]
fn chroma(p: [u8; 3]) -> u8 {
    p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2])
}

#[inline]
fn lerp_bgr(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    // Interpolation stays in the byte range, so rounding only needs a
    // half-unit offset before truncation.
    debug_assert!((0.0..=1.0).contains(&t));
    std::array::from_fn(|c| (f32::from(a[c]) + (f32::from(b[c]) - f32::from(a[c])) * t + 0.5) as u8)
}

/// Derive a 3-tone harmonious stardust palette purely from the local outer
/// background colour (0% interior pixels):
/// - `[0]`: primary contrast anchor grain
/// - `[1]`: frosted mid-depth dust layer
/// - `[2]`: delicate highlight / shimmer glint
fn stardust_inks(base: [u8; 3], prefer_dark: bool) -> [[u8; 3]; 3] {
    let luma = luma_u32(base) as f32 / 256.0;
    // Chroma controls how much local colour enters the inks. The two
    // ends of this ramp retain the slate and tinted palettes respectively.
    let chroma_weight = ramp(chroma(base) as f32, 4.0, 64.0);
    let dark = base.map(|v| (f32::from(v) * 0.32 + 0.5) as u8);
    let light = lerp_bgr(base, [255, 251, 247], 0.80);
    let neutral = lerp_bgr([44, 41, 39], [94, 74, 60], ramp(luma, 165.0, 248.0));
    let shadow = lerp_bgr(neutral, dark, chroma_weight);
    let mid_light = lerp_bgr([232, 197, 173], lerp_bgr(base, light, 0.75), chroma_weight);
    let mid_dark = lerp_bgr([162, 134, 114], lerp_bgr(base, dark, 0.60), chroma_weight);
    let gleam = lerp_bgr(
        [134, 88, 76],
        lerp_bgr(base, [255, 253, 250], 0.72),
        chroma_weight,
    );
    // Stagger the three brightness ramps so the midtones retain contrasting
    // grains even while the primary ink changes from light to dark. Do this
    // when building the colour field, outside the animation loop.
    let bias = if prefer_dark { 8.0 } else { -8.0 };
    [
        lerp_bgr(light, shadow, ramp(luma - bias, 45.0, 151.0)),
        lerp_bgr(mid_light, mid_dark, ramp(luma - bias, 136.0, 224.0)),
        lerp_bgr([255, 251, 246], gleam, ramp(luma - bias, 172.0, 245.0)),
    ]
}

#[inline]
fn mix_u32(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^ (h >> 16)
}

#[inline]
fn rand_f32(state: &mut u32) -> f32 {
    let mut s = *state;
    s ^= s << 13;
    s ^= s >> 17;
    s ^= s << 5;
    *state = s;
    s as f32 / u32::MAX as f32
}

impl Mask {
    fn use_tile(&self, w: usize, h: usize) -> bool {
        let cell = (CELL_LOGICAL * self.scale).round() as usize;
        let margin = (13.0 * self.scale).ceil() as usize;
        // A long, thin line can be cheaper to draw directly than a complete
        // 19 by 13 tile, even if it crosses one period boundary.
        (w + 2 * margin).div_ceil(cell) * (h + 2 * margin).div_ceil(cell)
            >= (PERIOD_X * PERIOD_Y) as usize
    }

    /// World-space particle lattice with epoch-rehashed birth -> glide -> dissolve
    /// lifecycles and 3-layer parallax depth. Particles continuously emerge in new
    /// positions, drift smoothly along a coherent breeze, and fade out so the
    /// pattern never feels fixed and dragging/resizing never stretches a texture.
    fn dust_field(&self, w: usize, h: usize, time: f32, wrapped: bool) -> DustField {
        let cell_px = (CELL_LOGICAL * self.scale).round().max(8.0);
        let pw = (PERIOD_X as f32 * cell_px).round() as usize;
        let ph = (PERIOD_Y as f32 * cell_px).round() as usize;
        let pw_f = pw as f32;
        let ph_f = ph as f32;
        let kx = TAU / pw_f;
        let ky = TAU / ph_f;

        let (buf_w, buf_h, cx0, cx1, cy0, cy1, orig_x, orig_y) = if wrapped {
            (pw, ph, 0, PERIOD_X - 1, 0, PERIOD_Y - 1, 0.0f32, 0.0f32)
        } else {
            // Cover max glide travel (<= 11.1 * scale) + max radius (1.4 * scale).
            let margin = (13.0 * self.scale).ceil() as i32;
            let wx0 = self.world_origin.x;
            let wy0 = self.world_origin.y;
            let c0x = ((wx0 - margin) as f32 / cell_px).floor() as i32;
            let c1x = ((wx0 + w as i32 + margin) as f32 / cell_px).floor() as i32;
            let c0y = ((wy0 - margin) as f32 / cell_px).floor() as i32;
            let c1y = ((wy0 + h as i32 + margin) as f32 / cell_px).floor() as i32;
            (w, h, c0x, c1x, c0y, c1y, wx0 as f32, wy0 as f32)
        };

        // Base ambient fog on the primary layer makes the veil unmistakably opaque.
        let mut buf = vec![[11u8, 0, 0]; buf_w * buf_h];
        for cy in cy0..=cy1 {
            let gy = cy.rem_euclid(PERIOD_Y) as u32;
            for cx in cx0..=cx1 {
                let gx = cx.rem_euclid(PERIOD_X) as u32;
                let cell_hash = mix_u32(
                    gx.wrapping_mul(0x9e37_79b1)
                        .wrapping_add(gy.wrapping_mul(0x85eb_ca77))
                        ^ 0x51a7_c0de,
                );
                for p in 0..PARTICLES_PER_CELL {
                    let mut slot = mix_u32(cell_hash ^ p.wrapping_mul(0x27d4_eb2d)) | 1;
                    let (min_life, span_life, base_r_lo, base_r_hi, travel, base_a_lo, base_a_hi) =
                        if p < 50 {
                            (2.8, 2.4, 0.36, 0.66, 7.5, 0.46, 0.72)
                        } else if p < 92 {
                            (2.1, 2.0, 0.68, 1.04, 12.0, 0.66, 0.96)
                        } else {
                            (1.5, 1.4, 0.96, 1.34, 15.0, 0.80, 1.00)
                        };
                    let lifetime = min_life + rand_f32(&mut slot) * span_life;
                    let phase0 = rand_f32(&mut slot);
                    let age = time / lifetime + phase0;
                    let epoch = age.floor() as i32 as u32;
                    let life = age.fract();
                    let fade = (life * PI).sin();
                    if fade <= 0.03 {
                        continue;
                    }
                    let envelope = fade.powf(0.82);

                    let mut gen_seed = mix_u32(slot ^ epoch.wrapping_mul(0x9e37_79b9)) | 1;
                    let bx = (cx as f32 + rand_f32(&mut gen_seed)) * cell_px;
                    let by = (cy as f32 + rand_f32(&mut gen_seed)) * cell_px;
                    let base_r = base_r_lo + rand_f32(&mut gen_seed) * (base_r_hi - base_r_lo);
                    let base_a = base_a_lo + rand_f32(&mut gen_seed) * (base_a_hi - base_a_lo);
                    let spread_angle = rand_f32(&mut gen_seed) * TAU;
                    let spread_mag = 0.28 + rand_f32(&mut gen_seed) * 0.42;
                    let tone_roll = rand_f32(&mut gen_seed);
                    // ~64% primary contrast anchor, ~22% frosted mid-depth, ~14% luminous glint.
                    let layer: usize = if p < 50 {
                        if tone_roll < 0.70 {
                            0
                        } else {
                            1
                        }
                    } else if p < 92 {
                        if tone_roll < 0.65 {
                            0
                        } else if tone_roll < 0.90 {
                            1
                        } else {
                            2
                        }
                    } else if tone_roll < 0.35 {
                        0
                    } else {
                        2
                    };

                    let u = bx.rem_euclid(pw_f);
                    let v = by.rem_euclid(ph_f);
                    let breeze_time = time * 0.42;
                    let flow_ang = (u * (2.0 * kx) + breeze_time).sin() * 1.4
                        + (v * (2.0 * ky) - breeze_time * 0.8).cos() * 1.4
                        + 0.45;
                    let dir_x = flow_ang.cos() * 0.72 + spread_angle.cos() * spread_mag;
                    let dir_y = flow_ang.sin() * 0.72 + spread_angle.sin() * spread_mag;

                    let shift = (life - 0.5) * travel * self.scale;
                    let lx = (bx - orig_x) + dir_x * shift;
                    let ly = (by - orig_y) + dir_y * shift;

                    let radius = base_r * self.scale * (0.72 + 0.28 * envelope);
                    let alpha = (base_a * envelope).clamp(0.0, 1.0);

                    let y0 = (ly - radius).floor() as i32;
                    let y1 = (ly + radius).floor() as i32;
                    let x0 = (lx - radius).floor() as i32;
                    let x1 = (lx + radius).floor() as i32;

                    if wrapped {
                        for py in y0..=y1 {
                            let row = py.rem_euclid(buf_h as i32) as usize * buf_w;
                            let dy = py as f32 + 0.5 - ly;
                            for px in x0..=x1 {
                                let dx = px as f32 + 0.5 - lx;
                                let cov =
                                    (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                                if cov <= 0.0 {
                                    continue;
                                }
                                let k = row + px.rem_euclid(buf_w as i32) as usize;
                                let cur = buf[k][layer];
                                buf[k][layer] = cur + ((255 - cur) as f32 * alpha * cov) as u8;
                            }
                        }
                    } else {
                        let ry0 = y0.max(0);
                        let ry1 = y1.min(buf_h as i32 - 1);
                        let rx0 = x0.max(0);
                        let rx1 = x1.min(buf_w as i32 - 1);
                        if ry0 > ry1 || rx0 > rx1 {
                            continue;
                        }
                        for py in ry0..=ry1 {
                            let row = py as usize * buf_w;
                            let dy = py as f32 + 0.5 - ly;
                            for px in rx0..=rx1 {
                                let dx = px as f32 + 0.5 - lx;
                                let cov =
                                    (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
                                if cov <= 0.0 {
                                    continue;
                                }
                                let k = row + px as usize;
                                let cur = buf[k][layer];
                                buf[k][layer] = cur + ((255 - cur) as f32 * alpha * cov) as u8;
                            }
                        }
                    }
                }
            }
        }
        DustField {
            buf,
            stride: buf_w,
            height: buf_h,
        }
    }
}
