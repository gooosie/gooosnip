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
pub(crate) use editing::ObjectHit;
use editing::Transform;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Select,
    Rectangle,
    Arrow,
    Pen,
    Text,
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
    pub(crate) fn is_drawing(&self) -> bool {
        self.draft.is_some()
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
                    tool: Tool::Rectangle,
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
    pub(crate) fn apply(
        &self,
        image: &mut CroppedImage,
        origin: POINT,
        document: &Document,
    ) -> Result<()> {
        if image.pixels.len() != pixel_len(image.width, image.height)? || image.width > i32::MAX / 4
        {
            return Err(Error::new(E_INVALIDARG, "Invalid annotation image"));
        }
        if !document.has_marks() {
            return Ok(());
        }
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
            for mark in document
                .marks
                .iter()
                .enumerate()
                .filter_map(|(index, mark)| (document.editing_text != Some(index)).then_some(mark))
                .chain(document.draft.iter())
            {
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
                Tool::Text | Tool::Select => unreachable!(),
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
        for tool in [Tool::Rectangle, Tool::Arrow, Tool::Pen] {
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
