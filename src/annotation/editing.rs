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

    fn bounds(&self) -> RECT {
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

    fn handles(&self) -> Vec<(POINT, Handle)> {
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
        let r = self.bounds();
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

impl Document {
    pub(crate) fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub(crate) fn is_transforming(&self) -> bool {
        self.transform.is_some()
    }
    pub(crate) fn selected_bounds(&self) -> Option<RECT> {
        self.selected
            .and_then(|i| self.marks.get(i))
            .map(Mark::bounds)
    }
    pub(crate) fn selected_handles(&self) -> Vec<(POINT, Handle)> {
        self.selected
            .and_then(|i| self.marks.get(i))
            .map_or_else(Vec::new, Mark::handles)
    }
    pub(crate) fn deselect(&mut self) {
        self.selected = None;
    }

    #[cfg(test)]
    fn pick(&self, point: POINT) -> Option<ObjectHit> {
        self.pick_with_dpi(point, |_| 96)
    }

    pub(crate) fn pick_with_dpi(
        &self,
        point: POINT,
        dpi_at: impl Fn(POINT) -> i32,
    ) -> Option<ObjectHit> {
        if let Some(index) = self.selected {
            if let Some((_, handle)) = self.marks[index].handles().into_iter().find(|(p, _)| {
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
        let visible = self
            .marks
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, mark)| {
                mark.contains(point, false).then_some(ObjectHit {
                    index,
                    handle: None,
                })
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

    pub(crate) fn begin_transform(&mut self, hit: ObjectHit, point: POINT) {
        self.selected = Some(hit.index);
        self.style = self.marks[hit.index].style();
        self.tool = Some(Tool::Select);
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
                let mut resized = bounds;
                if matches!(handle, Handle::TopLeft | Handle::BottomLeft) {
                    resized.left =
                        (bounds.left + dx).clamp(clip.left, (bounds.right - 3).max(clip.left));
                } else {
                    resized.right =
                        (bounds.right + dx).clamp((bounds.left + 3).min(clip.right), clip.right);
                }
                if matches!(handle, Handle::TopLeft | Handle::TopRight) {
                    resized.top =
                        (bounds.top + dy).clamp(clip.top, (bounds.bottom - 3).max(clip.top));
                } else {
                    resized.bottom =
                        (bounds.bottom + dy).clamp((bounds.top + 3).min(clip.bottom), clip.bottom);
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
    pub(crate) fn set_weight(&mut self, weight: usize) {
        self.style.weight = weight.min(2);
        self.style.font_scale = 1.0;
        self.restyle_selected(true);
    }
    fn restyle_selected(&mut self, weight: bool) {
        if let Some(index) = self.selected {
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
        self.style = self.marks[index].style();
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
        let hit = doc.pick_with_dpi(click, dpi_at).unwrap();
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
        assert_eq!(doc.pick_with_dpi(p(33, 40), dpi_at).unwrap().handle, None);
        assert_eq!(
            doc.pick_with_dpi(p(34, 40), dpi_at).unwrap().handle,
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
            doc.pick_with_dpi(click, dpi_at).unwrap().handle,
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
