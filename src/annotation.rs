//! Editable annotation document and the shared preview/export renderer.
use crate::capture::{pixel_len, CroppedImage};
use std::ptr::null_mut;
use windows::{
    core::{w, Error, Result, PCWSTR},
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, POINT, RECT},
        Graphics::GdiPlus as gp,
    },
};

mod editing;
mod redaction;
pub(crate) use editing::ObjectHit;
use editing::Transform;
pub(crate) use redaction::{Backdrop, Redactions, FADE_IN_SECONDS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Select,
    Rectangle,
    Arrow,
    Pen,
    Text,
    Redact,
}

// ARGB, independent of GDI's reversed COLORREF channel order.
pub(crate) const COLORS: [u32; 5] = [
    0xffff_4b55,
    0xffff_cc33,
    0xff26_7dff,
    0xff35_c987,
    0xffff_ffff,
];

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Style {
    pub(crate) color: usize,
    pub(crate) weight: usize,
    pub(crate) dpi: i32,
    pub(crate) font_scale: f32,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            color: 0,
            weight: 1,
            dpi: 96,
            font_scale: 1.0,
        }
    }
}
impl Style {
    pub(crate) fn argb(self) -> u32 {
        COLORS[self.color.min(COLORS.len() - 1)]
    }
    fn stroke(self) -> f32 {
        [2.0, 4.0, 7.0][self.weight.min(2)] * self.dpi.max(96) as f32 / 96.0
    }
    pub(crate) fn font_pixels(self) -> i32 {
        ([18, 24, 32][self.weight.min(2)] as f32 * self.dpi.max(96) as f32 / 96.0 * self.font_scale)
            .round()
            .clamp(6.0, 768.0) as i32
    }
}

#[derive(Clone, PartialEq)]
enum Mark {
    Path {
        tool: Tool,
        points: Vec<POINT>,
        style: Style,
    },
    Text {
        point: POINT,
        text: String,
        style: Style,
    },
}

enum Edit {
    Added,
    Cleared(Vec<Mark>),
    Changed { index: usize, before: Mark },
    Removed { index: usize, mark: Mark },
}

#[derive(Default)]
pub(crate) struct Document {
    pub(crate) tool: Option<Tool>,
    pub(crate) style: Style,
    marks: Vec<Mark>,
    draft: Option<Mark>,
    history: Vec<Edit>,
    revision: u64,
    selected: Option<usize>,
    transform: Option<Transform>,
    editing_text: Option<usize>,
}
impl Document {
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }
    pub(crate) fn has_marks(&self) -> bool {
        !self.marks.is_empty() || self.draft.is_some()
    }
    pub(crate) fn has_redactions(&self) -> bool {
        self.marks.iter().chain(&self.draft).any(Mark::is_redaction)
    }
    pub(crate) fn is_drawing(&self) -> bool {
        self.draft.is_some()
    }
    pub(crate) fn is_drawing_redaction(&self) -> bool {
        self.draft.as_ref().is_some_and(Mark::is_redaction)
    }
    pub(crate) fn selected_redaction_index(&self) -> Option<usize> {
        self.selected
            .filter(|&i| self.marks.get(i).is_some_and(Mark::is_redaction))
    }
    pub(crate) fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }
    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn begin(&mut self, point: POINT, clip: RECT, dpi: i32) {
        let Some(tool) = self
            .tool
            .filter(|tool| !matches!(tool, Tool::Text | Tool::Select))
        else {
            return;
        };
        let point = clamp(point, clip);
        self.selected = None;
        self.draft = Some(Mark::Path {
            tool,
            points: vec![point],
            style: Style { dpi, ..self.style },
        });
        self.changed();
    }

    pub(crate) fn update(&mut self, point: POINT, clip: RECT) {
        let Some(Mark::Path { tool, points, .. }) = &mut self.draft else {
            return;
        };
        let point = clamp(point, clip);
        if points.last() == Some(&point) {
            return;
        }
        if *tool == Tool::Pen || points.len() == 1 {
            points.push(point);
        } else {
            points[1] = point;
        }
        self.changed();
    }

    pub(crate) fn end(&mut self, point: POINT, clip: RECT) {
        self.update(point, clip);
        if let Some(mark) = self.draft.take() {
            let keep = match &mark {
                Mark::Path {
                    tool: Tool::Pen, ..
                } => true,
                Mark::Path {
                    tool: Tool::Rectangle | Tool::Redact,
                    points,
                    ..
                } => points.len() > 1 && points[0].x != points[1].x && points[0].y != points[1].y,
                Mark::Path { points, .. } => points.len() > 1 && points[0] != points[1],
                _ => false,
            };
            if keep {
                self.marks.push(mark);
                self.history.push(Edit::Added);
                self.selected = Some(self.marks.len() - 1);
            }
            self.changed();
        }
    }

    pub(crate) fn cancel_draft(&mut self) {
        if self.draft.take().is_some() {
            self.changed();
        }
    }

    pub(crate) fn add_text(&mut self, point: POINT, text: String, style: Style) {
        if !text.trim().is_empty() {
            self.marks.push(Mark::Text { point, text, style });
            self.history.push(Edit::Added);
            self.selected = Some(self.marks.len() - 1);
            self.changed();
        }
    }

    pub(crate) fn undo(&mut self) {
        if self.is_transforming() {
            self.cancel_transform();
            return;
        }
        if self.is_drawing() {
            self.cancel_draft();
            return;
        }
        if let Some(edit) = self.history.pop() {
            match edit {
                Edit::Added => {
                    self.marks.pop();
                }
                Edit::Cleared(marks) => self.marks = marks,
                Edit::Changed { index, before } => self.marks[index] = before,
                Edit::Removed { index, mark } => self.marks.insert(index, mark),
            }
            self.selected = None;
            self.changed();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.cancel_draft();
        self.cancel_transform();
        self.selected = None;
        if !self.marks.is_empty() {
            self.history
                .push(Edit::Cleared(std::mem::take(&mut self.marks)));
            self.changed();
        }
    }
}

fn clamp(point: POINT, clip: RECT) -> POINT {
    POINT {
        x: point.x.clamp(clip.left, clip.right - 1),
        y: point.y.clamp(clip.top, clip.bottom - 1),
    }
}

/// GDI+ is part of Windows. Every drawing object is destroyed before shutdown.
pub(crate) struct Renderer(usize);
#[derive(Clone, Copy, Default)]
pub(crate) struct PreviewOptions<'a> {
    pub(crate) backdrop: Option<Backdrop<'a>>,
    pub(crate) fades: &'a [(usize, f32)],
    pub(crate) allow_blur_preview: bool,
}

impl Renderer {
    pub(crate) fn new() -> Result<Self> {
        let mut token = 0;
        let input = gp::GdiplusStartupInput {
            GdiplusVersion: 1,
            SuppressExternalCodecs: true.into(),
            ..Default::default()
        };
        unsafe {
            check(gp::GdiplusStartup(&mut token, &input, null_mut()))?;
        }
        Ok(Self(token))
    }

    /// Coordinates remain attached to the frozen desktop while the crop changes.
    /// Clipping happens in this cropped bitmap, so UI chrome never enters output.
    #[cfg(test)]
    pub(crate) fn apply(
        &self,
        image: &mut CroppedImage,
        origin: POINT,
        document: &Document,
    ) -> Result<()> {
        self.render(image, origin, document, 0.0, false)?;
        Ok(())
    }

    // OCR mode hides ordinary annotations but must keep all redactions visible.
    #[cfg(test)]
    pub(crate) fn render(
        &self,
        image: &mut CroppedImage,
        origin: POINT,
        document: &Document,
        seconds: f32,
        ocr: bool,
    ) -> Result<Redactions> {
        self.render_with_backdrop(image, origin, document, seconds, ocr, None)
    }

    pub(crate) fn render_with_backdrop(
        &self,
        image: &mut CroppedImage,
        origin: POINT,
        document: &Document,
        seconds: f32,
        ocr: bool,
        backdrop: Option<Backdrop<'_>>,
    ) -> Result<Redactions> {
        self.render_preview(
            image,
            origin,
            document,
            seconds,
            ocr,
            PreviewOptions {
                backdrop,
                fades: &[],
                allow_blur_preview: false,
            },
        )
    }

    pub(crate) fn render_preview(
        &self,
        image: &mut CroppedImage,
        origin: POINT,
        document: &Document,
        seconds: f32,
        ocr: bool,
        options: PreviewOptions<'_>,
    ) -> Result<Redactions> {
        if image.pixels.len() != pixel_len(image.width, image.height)? || image.width > i32::MAX / 4
        {
            return Err(Error::new(E_INVALIDARG, "Invalid annotation image"));
        }
        let masks = Redactions::new_with_options(
            document,
            image,
            origin,
            options.backdrop,
            options.fades,
            seconds,
            options.allow_blur_preview,
        );
        let mut ink = document
            .marks
            .iter()
            .enumerate()
            .filter_map(|(index, mark)| (document.editing_text != Some(index)).then_some(mark))
            .chain(document.draft.iter())
            .filter(|mark| !mark.is_redaction())
            .peekable();
        if !ocr && ink.peek().is_some() {
            self.draw_ink(image, origin, ink)?;
        }
        // Replace pixels last, including any earlier or later overlapping ink.
        masks.paint(&mut image.pixels, seconds);
        Ok(masks)
    }

    fn draw_ink<'a>(
        &self,
        image: &mut CroppedImage,
        origin: POINT,
        marks: impl Iterator<Item = &'a Mark>,
    ) -> Result<()> {
        unsafe {
            let mut bitmap = null_mut();
            check(gp::GdipCreateBitmapFromScan0(
                image.width,
                image.height,
                image.width * 4,
                0x0026_200a,
                Some(image.pixels.as_ptr()),
                &mut bitmap,
            ))?; // PixelFormat32bppARGB
            let bitmap = Image(bitmap);
            let mut graphics = null_mut();
            check(gp::GdipGetImageGraphicsContext(
                bitmap.0.cast(),
                &mut graphics,
            ))?;
            let graphics = Graphics(graphics);
            check(gp::GdipSetSmoothingMode(
                graphics.0,
                gp::SmoothingModeAntiAlias,
            ))?;
            check(gp::GdipSetTextRenderingHint(
                graphics.0,
                gp::TextRenderingHintAntiAliasGridFit,
            ))?;
            for mark in marks {
                draw_mark(graphics.0, mark, origin, image.width, image.height)?;
            }
            check(gp::GdipFlush(graphics.0, gp::FlushIntentionSync))?;
            drop(graphics);
            drop(bitmap);
        }
        for pixel in image.pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        Ok(())
    }
}
impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            gp::GdiplusShutdown(self.0);
        }
    }
}

fn check(status: gp::Status) -> Result<()> {
    if status.0 == 0 {
        Ok(())
    } else {
        Err(Error::new(
            E_FAIL,
            format!("Annotation drawing failed ({})", status.0),
        ))
    }
}

macro_rules! guard {
    ($name:ident, $kind:ty, $delete:path) => {
        struct $name(*mut $kind);
        impl Drop for $name {
            fn drop(&mut self) {
                unsafe {
                    let _ = $delete(self.0.cast());
                }
            }
        }
    };
}
guard!(Image, gp::GpBitmap, gp::GdipDisposeImage);
guard!(Graphics, gp::GpGraphics, gp::GdipDeleteGraphics);
guard!(Pen, gp::GpPen, gp::GdipDeletePen);
guard!(Brush, gp::GpSolidFill, gp::GdipDeleteBrush);
guard!(Family, gp::GpFontFamily, gp::GdipDeleteFontFamily);
guard!(Font, gp::GpFont, gp::GdipDeleteFont);
guard!(StringFormat, gp::GpStringFormat, gp::GdipDeleteStringFormat);

unsafe fn draw_mark(
    graphics: *mut gp::GpGraphics,
    mark: &Mark,
    origin: POINT,
    width: i32,
    height: i32,
) -> Result<()> {
    let position = |point: POINT| gp::PointF {
        X: (point.x - origin.x) as f32,
        Y: (point.y - origin.y) as f32,
    };
    let style = match mark {
        Mark::Path { style, .. } | Mark::Text { style, .. } => *style,
    };
    let mut brush = null_mut();
    check(gp::GdipCreateSolidFill(style.argb(), &mut brush))?;
    let brush = Brush(brush);
    match mark {
        Mark::Text { point, text, .. } => {
            let mut family = null_mut();
            check(gp::GdipCreateFontFamilyFromName(
                w!("Segoe UI"),
                null_mut(),
                &mut family,
            ))?;
            let family = Family(family);
            let mut font = null_mut();
            check(gp::GdipCreateFont(
                family.0,
                style.font_pixels() as f32,
                0,
                gp::UnitPixel,
                &mut font,
            ))?;
            let font = Font(font);
            let point = position(*point);
            let text: Vec<u16> = text.encode_utf16().collect();
            // Do not reflow when the crop is resized: only its clipping changes.
            let rect = gp::RectF {
                X: point.X,
                Y: point.Y,
                Width: (width as f32 - point.X).max(1.0),
                Height: (height as f32 - point.Y).max(1.0),
            };
            let mut format = null_mut();
            check(gp::GdipCreateStringFormat(
                gp::StringFormatFlagsNoWrap.0,
                0,
                &mut format,
            ))?;
            let format = StringFormat(format);
            check(gp::GdipDrawString(
                graphics,
                PCWSTR(text.as_ptr()),
                text.len() as i32,
                font.0,
                &rect,
                format.0,
                brush.0.cast(),
            ))?;
        }
        Mark::Path { tool, points, .. } => {
            let points: Vec<_> = points.iter().copied().map(position).collect();
            let first = points[0];
            let last = *points.last().unwrap();
            let stroke = style.stroke();
            let mut pen = null_mut();
            check(gp::GdipCreatePen1(
                style.argb(),
                stroke,
                gp::UnitPixel,
                &mut pen,
            ))?;
            let pen = Pen(pen);
            check(gp::GdipSetPenStartCap(pen.0, gp::LineCapRound))?;
            check(gp::GdipSetPenEndCap(pen.0, gp::LineCapRound))?;
            check(gp::GdipSetPenLineJoin(pen.0, gp::LineJoinRound))?;
            match tool {
                Tool::Rectangle => {
                    if first.X == last.X || first.Y == last.Y {
                        return Ok(());
                    }
                    check(gp::GdipDrawRectangle(
                        graphics,
                        pen.0,
                        first.X.min(last.X),
                        first.Y.min(last.Y),
                        (last.X - first.X).abs(),
                        (last.Y - first.Y).abs(),
                    ))?;
                }
                Tool::Arrow => {
                    let dx = last.X - first.X;
                    let dy = last.Y - first.Y;
                    let length = dx.hypot(dy);
                    if length < 1.0 {
                        return Ok(());
                    }
                    let head = (stroke * 3.8).max(10.0).min(length * 0.65);
                    let (ux, uy) = (dx / length, dy / length);
                    let base = gp::PointF {
                        X: last.X - ux * head,
                        Y: last.Y - uy * head,
                    };
                    check(gp::GdipDrawLine(
                        graphics, pen.0, first.X, first.Y, base.X, base.Y,
                    ))?;
                    let triangle = [
                        last,
                        gp::PointF {
                            X: base.X - uy * head * 0.48,
                            Y: base.Y + ux * head * 0.48,
                        },
                        gp::PointF {
                            X: base.X + uy * head * 0.48,
                            Y: base.Y - ux * head * 0.48,
                        },
                    ];
                    check(gp::GdipFillPolygon(
                        graphics,
                        brush.0.cast(),
                        triangle.as_ptr(),
                        3,
                        gp::FillModeWinding,
                    ))?;
                }
                Tool::Pen if points.len() == 1 => {
                    check(gp::GdipFillEllipse(
                        graphics,
                        brush.0.cast(),
                        first.X - stroke / 2.0,
                        first.Y - stroke / 2.0,
                        stroke,
                        stroke,
                    ))?;
                }
                Tool::Pen => {
                    check(gp::GdipDrawLines(
                        graphics,
                        pen.0,
                        points.as_ptr(),
                        points.len() as i32,
                    ))?;
                }
                Tool::Text | Tool::Select | Tool::Redact => unreachable!(),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect() -> RECT {
        RECT {
            left: 20,
            top: 30,
            right: 140,
            bottom: 130,
        }
    }
    fn point(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }
    fn image() -> CroppedImage {
        CroppedImage {
            width: 120,
            height: 100,
            pixels: vec![255; 120 * 100 * 4],
        }
    }

    #[test]
    fn drafts_clamp_to_crop_and_undo_and_clear_restore_the_document() {
        let mut doc = Document {
            tool: Some(Tool::Arrow),
            ..Default::default()
        };
        doc.begin(point(40, 50), rect(), 96);
        doc.update(point(1000, -10), rect());
        assert!(doc.is_drawing());
        assert!(!doc.can_undo());
        if let Some(Mark::Path { points, .. }) = &doc.draft {
            assert_eq!(points[1], point(139, 30));
        }
        doc.end(point(100, 90), rect());
        assert!(!doc.is_drawing());
        assert!(doc.can_undo());
        doc.add_text(point(60, 60), "中文标记".into(), Style::default());
        doc.undo();
        assert_eq!(doc.marks.len(), 1);
        doc.clear();
        assert!(!doc.has_marks());
        assert!(doc.can_undo());
        doc.undo();
        assert_eq!(
            doc.marks.len(),
            1,
            "clearing annotations must also be undoable"
        );
        doc.undo();
        assert!(!doc.has_marks());
    }

    #[test]
    fn empty_shapes_are_discarded_but_pen_clicks_make_a_dot() {
        let mut doc = Document {
            tool: Some(Tool::Rectangle),
            ..Default::default()
        };
        doc.begin(point(40, 40), rect(), 96);
        doc.end(point(40, 40), rect());
        assert!(!doc.has_marks());
        doc.tool = Some(Tool::Pen);
        doc.begin(point(40, 40), rect(), 96);
        doc.end(point(40, 40), rect());
        assert!(doc.can_undo());
        doc.add_text(point(40, 40), "\r\n ".into(), Style::default());
        assert_eq!(doc.marks.len(), 1);
    }

    #[test]
    fn zero_length_drafts_can_be_previewed_before_the_mouse_moves() -> Result<()> {
        let renderer = Renderer::new()?;
        for tool in [Tool::Rectangle, Tool::Arrow, Tool::Pen, Tool::Redact] {
            let mut doc = Document {
                tool: Some(tool),
                ..Default::default()
            };
            doc.begin(point(40, 40), rect(), 96);
            renderer.apply(&mut image(), point(20, 30), &doc)?;
            doc.cancel_draft();
            assert!(!doc.has_marks());
        }
        Ok(())
    }

    #[test]
    fn particle_frames_replace_all_sensitive_pixels_even_for_overlaps_and_ocr() -> Result<()> {
        let renderer = Renderer::new()?;
        let origin = point(20, 30);
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(90, 95), rect(), 96);
        doc.end(point(35, 45), rect());
        doc.begin(point(65, 48), rect(), 144);
        doc.end(point(136, 128), rect());
        let mut first = image();
        let mut second = image();
        for y in 0..100 {
            for x in 0..120 {
                if ((13..73).contains(&x) && (13..68).contains(&y)) || (x >= 42 && y >= 15) {
                    let i = (y * 120 + x) * 4;
                    first.pixels[i..i + 4].copy_from_slice(&[3, 17, 71, 255]);
                    second.pixels[i..i + 4].copy_from_slice(&[200, 204, 252, 255]);
                }
            }
        }
        let masks = Redactions::new(&doc, &first, origin);
        masks.blank_for_ocr(&mut first);
        assert_eq!(first.pixels, image().pixels);
        let mut preview = image();
        let animated = renderer.render(&mut preview, origin, &doc, 0.0, false)?;
        assert_ne!(preview.pixels, image().pixels);
        let before = preview.pixels.clone();
        animated.paint(&mut preview.pixels, 0.9);
        assert_ne!(preview.pixels, before);
        renderer.render(&mut second, origin, &doc, 0.9, false)?;
        assert_eq!(
            second.pixels, preview.pixels,
            "export must equal the final preview"
        );
        assert!(preview.pixels.chunks_exact(4).all(|p| p[3] == 255));
        assert!(preview.pixels[..13 * 120 * 4].iter().all(|&c| c == 255));
        doc.tool = Some(Tool::Pen);
        doc.begin(point(60, 70), rect(), 96);
        doc.end(point(60, 70), rect());
        renderer.render(&mut first, origin, &doc, 0.9, false)?;
        assert_eq!(
            first.pixels, preview.pixels,
            "ink under a mask must stay hidden"
        );
        Ok(())
    }

    #[test]
    fn large_redaction_repaints_partial_tiles_without_touching_the_rest() {
        let clip = RECT {
            left: 0,
            top: 0,
            right: 777,
            bottom: 283,
        };
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(8, 7), clip, 96);
        doc.end(point(767, 272), clip);
        let mut frame = CroppedImage {
            width: 777,
            height: 283,
            pixels: vec![0; 777 * 283 * 4],
        };
        let masks = Redactions::new(&doc, &frame, point(0, 0));
        masks.paint(&mut frame.pixels, 2.5);
        for (i, pixel) in frame.pixels.chunks_exact(4).enumerate() {
            if (6..770).contains(&(i % 777)) && (5..275).contains(&(i / 777)) {
                assert_eq!(pixel[3], 255);
            } else {
                assert_eq!(pixel, [0; 4]);
            }
        }
    }

    #[test]
    fn shared_particle_tiles_match_individual_masks_after_fading() {
        let clip = RECT {
            left: 0,
            top: 0,
            right: 805,
            bottom: 570,
        };
        let frame = || CroppedImage {
            width: clip.right,
            height: clip.bottom,
            pixels: vec![255; 805 * 570 * 4],
        };
        let origin = point(0, 0);
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        let mut expected = frame();
        for (start, end) in [
            (point(8, 10), point(787, 258)),
            (point(44, 281), point(779, 551)),
        ] {
            doc.begin(start, clip, 96);
            doc.end(end, clip);
            let mut single = Document {
                tool: Some(Tool::Redact),
                ..Default::default()
            };
            single.begin(start, clip, 96);
            single.end(end, clip);
            Redactions::new(&single, &frame(), origin).paint(&mut expected.pixels, 1.5);
        }
        let mut actual = frame();
        let masks =
            Redactions::new_with_options(&doc, &actual, origin, None, &[(1, 1.0)], 1.0, true);
        masks.paint(&mut actual.pixels, 1.0);
        masks.animate_paint(&mut actual.pixels, 1.5);
        assert!(actual.pixels == expected.pixels);
    }

    #[test]
    fn redaction_adapts_to_uniform_and_gradient_backgrounds_with_zero_interior_leakage() {
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(35, 45), rect(), 96);
        doc.end(point(110, 80), rect());

        // Uniform dark, green, amber, and white backgrounds all get visible,
        // appropriately directional 3-layer stardust contrast.
        for bg in [
            [38, 27, 26, 255],
            [105, 236, 149, 255],
            [206, 240, 255, 255],
            [255, 255, 255, 255],
        ] {
            let mut frame = image();
            frame.pixels = bg.repeat(120 * 100);
            let masks = Redactions::new(&doc, &frame, point(20, 30));
            masks.paint(&mut frame.pixels, 0.5);
            let bg_luma =
                (29 * u32::from(bg[0]) + 150 * u32::from(bg[1]) + 77 * u32::from(bg[2])) / 256;
            let mut min_luma = 255u32;
            let mut max_luma = 0u32;
            let mut contrast = 0u32;
            for p in frame.pixels.chunks_exact(4) {
                let l = (29 * u32::from(p[0]) + 150 * u32::from(p[1]) + 77 * u32::from(p[2])) / 256;
                min_luma = min_luma.min(l);
                max_luma = max_luma.max(l);
                contrast += u32::from(p[0].abs_diff(bg[0]))
                    + u32::from(p[1].abs_diff(bg[1]))
                    + u32::from(p[2].abs_diff(bg[2]));
            }
            assert!(contrast > 0);
            if bg_luma < 128 {
                assert!(
                    max_luma > bg_luma + 50,
                    "dark bg lacked bright stardust: {bg:?}"
                );
            } else {
                assert!(
                    min_luma + 40 < bg_luma,
                    "light bg lacked dark anchor dust: {bg:?}"
                );
            }
        }

        // Split top-blue / bottom-white gradient: interior pixels must have zero effect,
        // while the interpolated background smoothly transitions top -> bottom.
        let make_split = |secret: [u8; 4]| {
            let mut frame = image();
            for y in 0..100usize {
                let row_bg = if y < 32 {
                    [233, 125, 46, 255]
                } else {
                    [255, 255, 255, 255]
                };
                for x in 0..120usize {
                    let i = (y * 120 + x) * 4;
                    let inside = (13..93).contains(&x) && (13..53).contains(&y);
                    frame.pixels[i..i + 4].copy_from_slice(if inside { &secret } else { &row_bg });
                }
            }
            frame
        };
        let mut a = make_split([0, 0, 255, 255]);
        let mut b = make_split([0, 0, 0, 255]);
        let masks_a = Redactions::new(&doc, &a, point(20, 30));
        let masks_b = Redactions::new(&doc, &b, point(20, 30));
        masks_a.blank_for_ocr(&mut a);
        masks_b.blank_for_ocr(&mut b);
        assert_eq!(a.pixels, b.pixels, "OCR blank fill leaked interior pixels");
        // Top of mask stays noticeably bluer (lower R) than bottom of mask.
        let top_r = a.pixels[(16 * 120 + 50) * 4 + 2];
        let bot_r = a.pixels[(49 * 120 + 50) * 4 + 2];
        assert!(
            top_r + 40 < bot_r,
            "boundary interpolation did not follow gradient: top_r={top_r}, bot_r={bot_r}"
        );
        masks_a.paint(&mut a.pixels, 0.7);
        masks_b.paint(&mut b.pixels, 0.7);
        assert_eq!(
            a.pixels, b.pixels,
            "gradient particle redaction leaked interior pixels"
        );
    }

    #[test]
    fn expanding_redaction_uncovers_world_locked_particles_without_stretching() -> Result<()> {
        let renderer = Renderer::new()?;
        let clip = RECT {
            left: 0,
            top: 0,
            right: 420,
            bottom: 260,
        };
        let render_width = |end_x: i32| -> Result<CroppedImage> {
            let mut doc = Document {
                tool: Some(Tool::Redact),
                ..Default::default()
            };
            doc.begin(point(20, 30), clip, 96);
            doc.end(point(end_x, 120), clip);
            let mut img = CroppedImage {
                width: 420,
                height: 260,
                pixels: vec![255; 420 * 260 * 4],
            };
            renderer.render(&mut img, point(0, 0), &doc, 1.25, false)?;
            Ok(img)
        };
        // Check both normal growth (80 -> 220) and crossing the wrapped tile threshold (380 > 304).
        let narrow = render_width(100)?;
        let medium = render_width(240)?;
        let wide = render_width(400)?;
        for y in 42..108usize {
            for x in 32..88usize {
                let i = (y * 420 + x) * 4;
                assert_eq!(
                    &narrow.pixels[i..i + 4],
                    &medium.pixels[i..i + 4],
                    "particles stretched between narrow and medium at ({x}, {y})"
                );
                assert_eq!(
                    &narrow.pixels[i..i + 4],
                    &wide.pixels[i..i + 4],
                    "particles shifted across wrapped tile boundary at ({x}, {y})"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn thin_dark_border_near_mask_edge_does_not_darken_redaction() -> Result<()> {
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(35, 45), rect(), 96);
        doc.end(point(110, 80), rect());
        let mut frame = image();
        // Place a 1px black border right outside the top edge of the mask (y = 12).
        for x in 0..120usize {
            let i = (12 * 120 + x) * 4;
            frame.pixels[i..i + 4].copy_from_slice(&[0, 0, 0, 255]);
        }
        let masks = Redactions::new(&doc, &frame, point(20, 30));
        masks.blank_for_ocr(&mut frame);
        // The multi-pixel outer band median rejects the 1px dark border completely.
        let near_top = &frame.pixels[(14 * 120 + 50) * 4..][..3];
        assert!(
            near_top.iter().all(|&c| c > 240),
            "1px dark border darkened the mask edge: {near_top:?}"
        );
        Ok(())
    }

    #[test]
    fn crop_sampling_excludes_entire_masks_even_when_they_are_offscreen() -> Result<()> {
        let renderer = Renderer::new()?;
        let desktop = RECT {
            left: 0,
            top: 0,
            right: 200,
            bottom: 180,
        };
        let origin = point(20, 30);
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        // The crop is entirely within a larger mask. Change only the ring
        // outside the new crop, still inside the original mask.
        doc.begin(point(10, 12), desktop, 96);
        doc.end(point(155, 145), desktop);
        let render = |doc: &Document, ring: RECT, value: u8| -> Result<_> {
            let mut world = vec![255; 200 * 180 * 4];
            for y in ring.top..ring.bottom {
                for x in ring.left..ring.right {
                    if !(20..140).contains(&x) || !(30..130).contains(&y) {
                        let i = (y * 200 + x) as usize * 4;
                        world[i..i + 3].fill(value);
                    }
                }
            }
            let backdrop = Some(Backdrop {
                width: 200,
                height: 180,
                pixels: &world,
            });
            let mut output = image();
            let mut ocr = image();
            renderer.render_with_backdrop(&mut output, origin, doc, 1.0, false, backdrop)?;
            Redactions::new_with_backdrop(doc, &ocr, origin, backdrop).blank_for_ocr(&mut ocr);
            Ok((output.pixels, ocr.pixels))
        };
        let verify = |doc: &Document, ring| -> Result<()> {
            let (a, x) = render(doc, ring, 0)?;
            let (b, y) = render(doc, ring, 255)?;
            assert!(a == b, "desktop samples affected export");
            assert!(x == y, "desktop samples affected OCR");
            Ok(())
        };
        verify(
            &doc,
            RECT {
                left: 15,
                top: 25,
                right: 145,
                bottom: 135,
            },
        )?;
        // A second mask ends exactly at the top of the crop after padding.
        doc.clear();
        doc.begin(point(20, 30), desktop, 96);
        doc.end(point(139, 60), desktop);
        doc.begin(point(20, 10), desktop, 96);
        doc.end(point(139, 27), desktop);
        verify(
            &doc,
            RECT {
                left: 20,
                top: 25,
                right: 140,
                bottom: 30,
            },
        )
    }

    #[test]
    fn a_new_blur_and_fade_never_reveal_an_older_mask() -> Result<()> {
        let renderer = Renderer::new()?;
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(35, 45), rect(), 96);
        doc.end(point(100, 105), rect());
        let render = |doc: &Document, secret: u8| -> Result<_> {
            let mut frame = image();
            for y in 20..70 {
                frame.pixels[(y * 120 + 20) * 4..(y * 120 + 75) * 4].fill(secret);
            }
            let masks = renderer.render_preview(
                &mut frame,
                point(20, 30),
                doc,
                1.0,
                false,
                PreviewOptions {
                    allow_blur_preview: true,
                    fades: &[(1, 1.0)],
                    ..Default::default()
                },
            )?;
            let first = frame.pixels.clone();
            masks.animate_paint(&mut frame.pixels, 1.1);
            Ok((first, frame.pixels))
        };
        doc.begin(point(128, 115), rect(), 96);
        doc.update(point(50, 53), rect());
        assert!(
            render(&doc, 0)? == render(&doc, 255)?,
            "draft revealed a mask"
        );
        doc.end(point(50, 53), rect());
        assert!(
            render(&doc, 0)? == render(&doc, 255)?,
            "fade revealed a mask"
        );
        Ok(())
    }

    #[test]
    fn full_crop_redaction_uses_backdrop_and_theme_without_inverting() -> Result<()> {
        let renderer = Renderer::new()?;
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(20, 30), rect(), 96);
        doc.end(point(140, 130), rect());

        // With a white desktop backdrop surrounding the crop, redacting the entire
        // crop stays white even while the UI theme is Dark.
        {
            let _dark = crate::theme::ThemeGuard::set(crate::theme::ResolvedTheme::Dark);
            let desktop = vec![255u8; 200 * 200 * 4];
            let mut crop = image();
            let masks = renderer.render_with_backdrop(
                &mut crop,
                point(20, 30),
                &doc,
                0.5,
                false,
                Some(Backdrop {
                    width: 200,
                    height: 200,
                    pixels: &desktop,
                }),
            )?;
            let mut blank = image();
            masks.blank_for_ocr(&mut blank);
            assert!(
                blank
                    .pixels
                    .chunks_exact(4)
                    .all(|p| p[0] > 245 && p[2] > 245),
                "full-crop redaction ignored white surrounding desktop backdrop"
            );
        }

        // Without any backdrop (full physical monitor), fallback follows Light theme
        // instead of inverting to a dark navy block.
        {
            let _light = crate::theme::ThemeGuard::set(crate::theme::ResolvedTheme::Light);
            let mut crop = image();
            let masks = Redactions::new(&doc, &crop, point(20, 30));
            masks.blank_for_ocr(&mut crop);
            assert!(
                crop.pixels
                    .chunks_exact(4)
                    .all(|p| p[0] > 220 && p[2] > 220),
                "full-monitor redaction inverted to dark on light theme"
            );
        }
        Ok(())
    }

    #[test]
    fn particle_field_continuously_evolves_across_epochs_instead_of_staying_fixed() -> Result<()> {
        let renderer = Renderer::new()?;
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(35, 45), rect(), 96);
        doc.end(point(110, 80), rect());
        let mut f0 = image();
        let mut f1 = image();
        let mut f2 = image();
        renderer.render(&mut f0, point(20, 30), &doc, 0.0, false)?;
        renderer.render(&mut f1, point(20, 30), &doc, 1.8, false)?;
        renderer.render(&mut f2, point(20, 30), &doc, 4.5, false)?;
        let diff = |a: &[u8], b: &[u8]| {
            a.chunks_exact(4)
                .zip(b.chunks_exact(4))
                .filter(|(pa, pb)| pa[0].abs_diff(pb[0]) >= 12)
                .count()
        };
        assert!(diff(&f0.pixels, &f1.pixels) > 400);
        assert!(diff(&f0.pixels, &f2.pixels) > 400);
        assert!(diff(&f1.pixels, &f2.pixels) > 400);
        Ok(())
    }

    #[test]
    fn chromatic_outlier_near_edge_does_not_stain_white_redaction_red_or_yellow() -> Result<()> {
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(35, 45), rect(), 96);
        doc.end(point(110, 68), rect());
        let mut frame = image();
        // Place bright red and yellow UI icons/badges directly outside the left edge,
        // plus alternating red/cyan ClearType-like fringes near the top-left corner.
        for y in 12..42usize {
            for x in 6..13usize {
                let i = (y * 120 + x) * 4;
                let color = if y < 26 {
                    [0, 0, 255, 255] // pure red (BGR)
                } else {
                    [0, 255, 255, 255] // pure yellow (BGR)
                };
                frame.pixels[i..i + 4].copy_from_slice(&color);
            }
        }
        let masks = Redactions::new(&doc, &frame, point(20, 30));
        masks.blank_for_ocr(&mut frame);
        for y in 14..38usize {
            for x in 14..90usize {
                let p = &frame.pixels[(y * 120 + x) * 4..][..3];
                assert!(
                    p[0] > 240 && p[1] > 240 && p[2] > 240,
                    "red/yellow icon stained white mask at ({x}, {y}): {p:?}"
                );
            }
        }

        // Harder case: mask spans a dark-gray / white split (so it enters Surface::Field)
        // with ClearType orange/red subpixel fringes along the top edge. Every output
        // background pixel must remain neutral (low chroma), never yellow or red.
        let mut split = image();
        for y in 0..100usize {
            for x in 0..120usize {
                let bg = if x < 52 {
                    [34u8, 34, 34, 255]
                } else {
                    [250, 250, 250, 255]
                };
                let i = (y * 120 + x) * 4;
                split.pixels[i..i + 4].copy_from_slice(&bg);
            }
        }
        // Inject a 1px ClearType orange/red fringe + 1px dark text line right outside top edge.
        for x in 13..93usize {
            let i_fringe = (12 * 120 + x) * 4;
            let i_text = (11 * 120 + x) * 4;
            split.pixels[i_fringe..i_fringe + 4].copy_from_slice(&[40, 150, 245, 255]);
            split.pixels[i_text..i_text + 4].copy_from_slice(&[20, 20, 20, 255]);
        }
        let split_masks = Redactions::new(&doc, &split, point(20, 30));
        split_masks.blank_for_ocr(&mut split);
        for y in 14..38usize {
            for x in 14..90usize {
                let p = &split.pixels[(y * 120 + x) * 4..][..3];
                let chroma = p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]);
                assert!(
                    chroma <= 18,
                    "ClearType fringe stained neutral split mask at ({x}, {y}): {p:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn draft_redaction_blurs_then_fades_into_opaque_particles() -> Result<()> {
        let renderer = Renderer::new()?;
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(35, 45), rect(), 96);
        doc.update(point(110, 80), rect());

        // Paint high-contrast stripe inside the draft region to verify blur runs.
        let make_scene = || {
            let mut img = image();
            for y in 20..45usize {
                for x in 30..65usize {
                    let i = (y * 120 + x) * 4;
                    img.pixels[i..i + 4].copy_from_slice(&[30, 30, 30, 255]);
                }
            }
            img
        };
        let mut draft_img = make_scene();
        let draft_masks = renderer.render_preview(
            &mut draft_img,
            point(20, 30),
            &doc,
            0.0,
            false,
            PreviewOptions {
                allow_blur_preview: true,
                ..Default::default()
            },
        )?;
        assert!(!draft_masks.has_animated_particles());
        assert_ne!(draft_img.pixels, make_scene().pixels);

        // Commit the redaction and animate fade-in from t = 1.0 -> 1.5 (> FADE_IN_SECONDS).
        doc.end(point(110, 80), rect());
        let mut fading_start = make_scene();
        let fade_masks = renderer.render_preview(
            &mut fading_start,
            point(20, 30),
            &doc,
            1.0,
            false,
            PreviewOptions {
                fades: &[(0, 1.0)],
                allow_blur_preview: true,
                ..Default::default()
            },
        )?;
        assert!(fade_masks.has_animated_particles());

        // Once fade completes, the preview matches the 100% opaque zero-interior export.
        let mut fading_done = make_scene();
        fade_masks.paint(&mut fading_done.pixels, 1.0 + FADE_IN_SECONDS + 0.1);
        let mut exported = image();
        renderer.render(
            &mut exported,
            point(20, 30),
            &doc,
            1.0 + FADE_IN_SECONDS + 0.1,
            false,
        )?;
        let inside_a = &fading_done.pixels[(32 * 120 + 50) * 4..][..4];
        let inside_b = &exported.pixels[(32 * 120 + 50) * 4..][..4];
        assert_eq!(inside_a, inside_b);
        Ok(())
    }

    #[test]
    fn redaction_at_crop_edges_uses_no_source_when_there_is_no_surrounding_ring() -> Result<()> {
        let renderer = Renderer::new()?;
        let mut doc = Document {
            tool: Some(Tool::Redact),
            ..Default::default()
        };
        doc.begin(point(30, 35), rect(), 192);
        doc.end(point(30, 85), rect());
        assert!(!doc.has_marks());
        doc.begin(point(20, 30), rect(), 192);
        doc.end(point(140, 130), rect());
        let mut light = image();
        let mut dark = image();
        dark.pixels.fill(0);
        renderer.apply(&mut light, point(20, 30), &doc)?;
        renderer.apply(&mut dark, point(20, 30), &doc)?;
        assert_eq!(light.pixels, dark.pixels);
        assert!(dark.pixels.chunks_exact(4).all(|p| p[3] == 255));
        let mut other = image();
        renderer.apply(&mut other, point(300, 300), &doc)?;
        assert_eq!(other.pixels, image().pixels);
        doc.undo();
        let mut original = image();
        renderer.apply(&mut original, point(20, 30), &doc)?;
        assert_eq!(original.pixels, image().pixels);
        Ok(())
    }

    #[test]
    fn native_render_preserves_bgra_and_crops_annotations_and_undo_restores_pixels() -> Result<()> {
        let renderer = Renderer::new()?;
        let mut doc = Document {
            tool: Some(Tool::Rectangle),
            ..Default::default()
        };
        doc.begin(point(35, 45), rect(), 96);
        doc.end(point(95, 95), rect());
        let mut output = image();
        renderer.apply(&mut output, point(20, 30), &doc)?;
        let pixel = |x: usize, y: usize| &output.pixels[(y * 120 + x) * 4..(y * 120 + x) * 4 + 4];
        assert_eq!(pixel(30, 15), &[0x55, 0x4b, 0xff, 255]);
        assert_eq!(pixel(30, 30), &[255; 4]);
        assert_eq!(pixel(0, 0), &[255; 4]);
        assert!(output.pixels.chunks_exact(4).all(|p| p[3] == 255));
        let mut elsewhere = image();
        renderer.apply(&mut elsewhere, point(300, 300), &doc)?;
        assert_eq!(elsewhere.pixels, image().pixels);
        doc.undo();
        let mut original = image();
        renderer.apply(&mut original, point(20, 30), &doc)?;
        assert_eq!(original.pixels, image().pixels);
        Ok(())
    }

    #[test]
    fn arrows_freehand_and_chinese_text_render_without_touching_the_source() -> Result<()> {
        let renderer = Renderer::new()?;
        for tool in [Tool::Arrow, Tool::Pen, Tool::Text] {
            let mut doc = Document {
                tool: Some(tool),
                ..Default::default()
            };
            if tool == Tool::Text {
                doc.add_text(point(25, 35), "标记 Test\n第二行".into(), Style::default());
            } else {
                doc.begin(point(30, 40), rect(), 96);
                doc.update(point(60, 50), rect());
                doc.end(point(110, 100), rect());
            }
            let source = image();
            let mut output = image();
            renderer.apply(&mut output, point(20, 30), &doc)?;
            assert_ne!(output.pixels, source.pixels);
            assert!(source.pixels.iter().all(|byte| *byte == 255));
        }
        Ok(())
    }
}
