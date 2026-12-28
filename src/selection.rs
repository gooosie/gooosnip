//! Selection interaction in physical screenshot pixels, without window handles.
use windows::Win32::Foundation::{POINT, RECT};

const MIN_SIZE: i32 = 3;
const HIT_RADIUS: i32 = 6;

pub(crate) fn hit_radius(dpi: i32) -> i32 {
    (HIT_RADIUS * dpi.clamp(96, 768) / 96).max(HIT_RADIUS)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    Draw,
    Move,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy)]
struct Drag {
    hit: Hit,
    start: POINT,
    original: RECT,
}

#[derive(Clone, Copy)]
struct WindowPress {
    start: POINT,
    candidate: Option<RECT>,
    threshold: POINT,
}

#[derive(Clone, Copy)]
pub(crate) struct Selection {
    width: i32,
    height: i32,
    rect: Option<RECT>,
    drag: Option<Drag>,
    preview: Option<RECT>,
    window_press: Option<WindowPress>,
}

impl Selection {
    pub(crate) fn new(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            rect: None,
            drag: None,
            preview: None,
            window_press: None,
        }
    }

    pub(crate) fn rect(&self) -> Option<RECT> {
        self.rect.or(self.preview)
    }

    pub(crate) fn is_dragging(&self) -> bool {
        self.drag.is_some() || self.window_press.is_some()
    }

    pub(crate) fn show_handles(&self) -> bool {
        self.rect.is_some_and(valid_rect) && !matches!(self.drag, Some(Drag { hit: Hit::Draw, .. }))
    }

    pub(crate) fn confirmed_rect(&self) -> Option<RECT> {
        if self.is_dragging() {
            None
        } else {
            self.rect.filter(|rect| valid_rect(*rect))
        }
    }

    pub(crate) fn loupe_anchor(&self, point: POINT) -> Option<POINT> {
        let clamp_x = |x: i32| x.clamp(0, (self.width - 1).max(0));
        let clamp_y = |y: i32| y.clamp(0, (self.height - 1).max(0));
        match self.drag {
            Some(drag) => {
                if drag.hit == Hit::Move {
                    return None;
                }
                if drag.hit == Hit::Draw {
                    return Some(POINT {
                        x: clamp_x(point.x),
                        y: clamp_y(point.y),
                    });
                }
                let rect = self.rect?;
                let x = match drag.hit {
                    Hit::Left | Hit::TopLeft | Hit::BottomLeft => rect.left,
                    Hit::Right | Hit::TopRight | Hit::BottomRight => rect.right - 1,
                    Hit::Top | Hit::Bottom => point.x.clamp(rect.left, rect.right - 1),
                    Hit::Draw | Hit::Move => unreachable!(),
                };
                let y = match drag.hit {
                    Hit::Top | Hit::TopLeft | Hit::TopRight => rect.top,
                    Hit::Bottom | Hit::BottomLeft | Hit::BottomRight => rect.bottom - 1,
                    Hit::Left | Hit::Right => point.y.clamp(rect.top, rect.bottom - 1),
                    Hit::Draw | Hit::Move => unreachable!(),
                };
                Some(POINT {
                    x: clamp_x(x),
                    y: clamp_y(y),
                })
            }
            None => self.confirmed_rect().is_none().then_some(POINT {
                x: clamp_x(point.x),
                y: clamp_y(point.y),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn cursor_hit(&self, point: POINT) -> Hit {
        self.cursor_hit_with_dpi(point, |_| 96)
    }

    pub(crate) fn cursor_hit_with_dpi(&self, point: POINT, dpi_at: impl Fn(POINT) -> i32) -> Hit {
        self.drag
            .map_or_else(|| self.hit_test_with_dpi(point, dpi_at), |drag| drag.hit)
    }

    #[cfg(test)]
    pub(crate) fn hit_test(&self, point: POINT) -> Hit {
        self.hit_test_with_dpi(point, |_| 96)
    }

    pub(crate) fn hit_test_with_dpi(&self, point: POINT, dpi_at: impl Fn(POINT) -> i32) -> Hit {
        let Some(rect) = self.rect else {
            return Hit::Draw;
        };
        // Match the DPI used to paint each handle, even across a monitor seam.
        // Prefer the nearest handle when small selections have overlapping hitboxes.
        if let Some((_, hit)) = handle_points(rect)
            .into_iter()
            .zip([
                Hit::TopLeft,
                Hit::Top,
                Hit::TopRight,
                Hit::Right,
                Hit::BottomRight,
                Hit::Bottom,
                Hit::BottomLeft,
                Hit::Left,
            ])
            .filter(|(center, _)| {
                let radius = hit_radius(dpi_at(*center)) as u32;
                center.x.abs_diff(point.x) <= radius && center.y.abs_diff(point.y) <= radius
            })
            .min_by_key(|(center, _)| {
                let dx = u64::from(center.x.abs_diff(point.x));
                let dy = u64::from(center.y.abs_diff(point.y));
                dx * dx + dy * dy
            })
        {
            return hit;
        }
        // Continuous edge targets use the DPI at the edge, not at the pointer.
        let x = point.x.clamp(rect.left, rect.right);
        let y = point.y.clamp(rect.top, rect.bottom);
        let radius_at = |x, y| hit_radius(dpi_at(POINT { x, y })) as u32;
        let left_radius = radius_at(rect.left, y);
        let right_radius = radius_at(rect.right, y);
        let top_radius = radius_at(x, rect.top);
        let bottom_radius = radius_at(x, rect.bottom);
        if point.x < rect.left.saturating_sub(left_radius as i32)
            || point.x > rect.right.saturating_add(right_radius as i32)
            || point.y < rect.top.saturating_sub(top_radius as i32)
            || point.y > rect.bottom.saturating_add(bottom_radius as i32)
        {
            return Hit::Draw;
        }
        // For tiny selections the edge hit areas overlap; choose the nearer
        // edge so both sides remain reachable.
        let left_distance = point.x.abs_diff(rect.left);
        let right_distance = point.x.abs_diff(rect.right);
        let top_distance = point.y.abs_diff(rect.top);
        let bottom_distance = point.y.abs_diff(rect.bottom);
        let left = left_distance <= left_radius && left_distance <= right_distance;
        let right = right_distance <= right_radius && right_distance < left_distance;
        let top = top_distance <= top_radius && top_distance <= bottom_distance;
        let bottom = bottom_distance <= bottom_radius && bottom_distance < top_distance;
        match (left, right, top, bottom) {
            (true, _, true, _) => Hit::TopLeft,
            (_, true, true, _) => Hit::TopRight,
            (true, _, _, true) => Hit::BottomLeft,
            (_, true, _, true) => Hit::BottomRight,
            (true, _, _, _) => Hit::Left,
            (_, true, _, _) => Hit::Right,
            (_, _, true, _) => Hit::Top,
            (_, _, _, true) => Hit::Bottom,
            _ => Hit::Move,
        }
    }

    pub(crate) fn begin(&mut self, point: POINT) {
        self.begin_with_dpi(point, |_| 96);
    }

    fn begin_with_dpi(&mut self, point: POINT, dpi_at: impl Fn(POINT) -> i32) {
        self.preview = None;
        self.window_press = None;
        let point = self.clamp_point(point);
        let hit = self.hit_test_with_dpi(point, dpi_at);
        let original = if hit == Hit::Draw {
            let rect = RECT {
                left: point.x,
                top: point.y,
                right: point.x,
                bottom: point.y,
            };
            self.rect = Some(rect);
            rect
        } else {
            self.rect.unwrap_or_default()
        };
        self.drag = Some(Drag {
            hit,
            start: point,
            original,
        });
    }

    /// Preview is visual only: it has no handles, toolbar or editable interior.
    /// Once a selection is committed, hovering never replaces the user's edits.
    pub(crate) fn preview_window(&mut self, candidate: Option<RECT>) -> bool {
        if self.rect.is_some() || self.is_dragging() {
            return false;
        }
        let candidate = candidate.filter(|rect| valid_rect(*rect));
        let changed = self.preview != candidate;
        self.preview = candidate;
        changed
    }

    #[cfg(test)]
    pub(crate) fn begin_with_window(
        &mut self,
        point: POINT,
        candidate: Option<RECT>,
        threshold: POINT,
    ) {
        self.begin_with_window_and_dpi(point, candidate, threshold, |_| 96);
    }

    pub(crate) fn begin_with_window_and_dpi(
        &mut self,
        point: POINT,
        candidate: Option<RECT>,
        threshold: POINT,
        dpi_at: impl Fn(POINT) -> i32,
    ) {
        if self.hit_test_with_dpi(point, &dpi_at) != Hit::Draw {
            self.begin_with_dpi(point, dpi_at);
            return;
        }
        self.rect = None;
        self.drag = None;
        self.preview = candidate.filter(|rect| valid_rect(*rect));
        self.window_press = Some(WindowPress {
            start: self.clamp_point(point),
            candidate: self.preview,
            threshold: POINT {
                x: threshold.x.max(1),
                y: threshold.y.max(1),
            },
        });
    }

    pub(crate) fn update(&mut self, point: POINT) {
        let point = self.clamp_point(point);
        if let Some(press) = self.window_press {
            if point.x.abs_diff(press.start.x) <= press.threshold.x as u32
                && point.y.abs_diff(press.start.y) <= press.threshold.y as u32
            {
                return;
            }
            // Once the drag threshold is crossed, this gesture stays a free
            // selection, even if the pointer returns close to its starting point.
            self.begin(press.start);
        }
        let Some(drag) = self.drag else {
            return;
        };
        let dx = point.x - drag.start.x;
        let dy = point.y - drag.start.y;
        let mut rect = drag.original;
        match drag.hit {
            Hit::Draw => rect = normalized_rect(drag.start, point),
            Hit::Move => {
                let width = rect.right - rect.left;
                let height = rect.bottom - rect.top;
                rect.left = rect.left.saturating_add(dx).clamp(0, self.width - width);
                rect.top = rect.top.saturating_add(dy).clamp(0, self.height - height);
                rect.right = rect.left + width;
                rect.bottom = rect.top + height;
            }
            hit => {
                if matches!(hit, Hit::Left | Hit::TopLeft | Hit::BottomLeft) {
                    rect.left = rect.left.saturating_add(dx).clamp(0, rect.right - MIN_SIZE);
                }
                if matches!(hit, Hit::Right | Hit::TopRight | Hit::BottomRight) {
                    rect.right = rect
                        .right
                        .saturating_add(dx)
                        .clamp(rect.left + MIN_SIZE, self.width);
                }
                if matches!(hit, Hit::Top | Hit::TopLeft | Hit::TopRight) {
                    rect.top = rect.top.saturating_add(dy).clamp(0, rect.bottom - MIN_SIZE);
                }
                if matches!(hit, Hit::Bottom | Hit::BottomLeft | Hit::BottomRight) {
                    rect.bottom = rect
                        .bottom
                        .saturating_add(dy)
                        .clamp(rect.top + MIN_SIZE, self.height);
                }
            }
        }
        self.rect = Some(rect);
    }

    pub(crate) fn end(&mut self, point: POINT) {
        if !self.is_dragging() {
            return;
        }
        self.update(point);
        if let Some(press) = self.window_press {
            self.rect = press.candidate;
        }
        self.stop_drag();
        self.rect = self.rect.filter(|rect| valid_rect(*rect));
    }

    pub(crate) fn stop_drag(&mut self) {
        self.drag = None;
        self.preview = None;
        self.window_press = None;
    }

    fn clamp_point(&self, point: POINT) -> POINT {
        POINT {
            x: point.x.clamp(0, self.width),
            y: point.y.clamp(0, self.height),
        }
    }
}

fn valid_rect(rect: RECT) -> bool {
    rect.right - rect.left >= MIN_SIZE && rect.bottom - rect.top >= MIN_SIZE
}

fn normalized_rect(start: POINT, end: POINT) -> RECT {
    RECT {
        left: start.x.min(end.x),
        top: start.y.min(end.y),
        right: start.x.max(end.x),
        bottom: start.y.max(end.y),
    }
}

pub(crate) fn handle_points(rect: RECT) -> [POINT; 8] {
    let middle_x = rect.left + (rect.right - rect.left) / 2;
    let middle_y = rect.top + (rect.bottom - rect.top) / 2;
    [
        POINT {
            x: rect.left,
            y: rect.top,
        },
        POINT {
            x: middle_x,
            y: rect.top,
        },
        POINT {
            x: rect.right,
            y: rect.top,
        },
        POINT {
            x: rect.right,
            y: middle_y,
        },
        POINT {
            x: rect.right,
            y: rect.bottom,
        },
        POINT {
            x: middle_x,
            y: rect.bottom,
        },
        POINT {
            x: rect.left,
            y: rect.bottom,
        },
        POINT {
            x: rect.left,
            y: middle_y,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }

    fn bounds(rect: Option<RECT>) -> Option<(i32, i32, i32, i32)> {
        rect.map(|rect| (rect.left, rect.top, rect.right, rect.bottom))
    }

    fn ready() -> Selection {
        let mut selection = Selection::new(100, 80);
        selection.begin(point(20, 20));
        selection.end(point(70, 60));
        selection
    }

    #[test]
    fn releasing_a_new_selection_keeps_it_ready_for_confirmation() {
        let mut selection = Selection::new(100, 80);
        selection.begin(point(70, 60));
        selection.update(point(20, 20));
        assert!(selection.confirmed_rect().is_none());
        assert!(!selection.show_handles());
        selection.end(point(20, 20));
        assert!(!selection.is_dragging());
        assert!(selection.show_handles());
        assert_eq!(bounds(selection.confirmed_rect()), Some((20, 20, 70, 60)));
    }

    #[test]
    fn dragging_in_all_four_directions_produces_the_same_bounds() {
        for (start, end) in [
            ((20, 20), (70, 60)),
            ((70, 60), (20, 20)),
            ((70, 20), (20, 60)),
            ((20, 60), (70, 20)),
        ] {
            let mut selection = Selection::new(100, 80);
            selection.begin(point(start.0, start.1));
            selection.end(point(end.0, end.1));
            assert_eq!(bounds(selection.confirmed_rect()), Some((20, 20, 70, 60)));
        }
    }

    #[test]
    fn all_eight_handles_and_the_interior_have_distinct_hits() {
        let selection = ready();
        let expected = [
            Hit::TopLeft,
            Hit::Top,
            Hit::TopRight,
            Hit::Right,
            Hit::BottomRight,
            Hit::Bottom,
            Hit::BottomLeft,
            Hit::Left,
        ];
        for (point, hit) in handle_points(selection.rect().unwrap())
            .into_iter()
            .zip(expected)
        {
            assert_eq!(selection.hit_test(point), hit);
        }
        assert_eq!(selection.hit_test(point(45, 40)), Hit::Move);
        assert_eq!(selection.hit_test(point(0, 0)), Hit::Draw);
        assert_eq!(selection.hit_test(point(17, 40)), Hit::Left);
    }

    #[test]
    fn every_edge_and_corner_resizes_the_expected_sides() {
        for (start, expected) in [
            ((20, 20), (25, 25, 70, 60)),
            ((45, 20), (20, 25, 70, 60)),
            ((70, 20), (20, 25, 75, 60)),
            ((70, 40), (20, 20, 75, 60)),
            ((70, 60), (20, 20, 75, 65)),
            ((45, 60), (20, 20, 70, 65)),
            ((20, 60), (25, 20, 70, 65)),
            ((20, 40), (25, 20, 70, 60)),
        ] {
            let mut selection = ready();
            selection.begin(point(start.0, start.1));
            selection.end(point(start.0 + 5, start.1 + 5));
            assert_eq!(bounds(selection.confirmed_rect()), Some(expected));
        }
    }

    #[test]
    fn moving_preserves_size_and_clamps_to_each_screen_boundary() {
        let mut selection = ready();
        selection.begin(point(45, 40));
        selection.update(point(-100, -100));
        assert_eq!(bounds(selection.rect()), Some((0, 0, 50, 40)));
        assert_eq!(selection.cursor_hit(point(0, 0)), Hit::Move);
        selection.end(point(1000, 1000));
        assert_eq!(bounds(selection.confirmed_rect()), Some((50, 40, 100, 80)));
    }

    #[test]
    fn resizing_clamps_at_screen_edges_and_never_inverts_the_rectangle() {
        let mut selection = ready();
        selection.begin(point(20, 20));
        selection.update(point(1000, 1000));
        assert_eq!(bounds(selection.rect()), Some((67, 57, 70, 60)));
        selection.end(point(-100, -100));
        assert_eq!(bounds(selection.confirmed_rect()), Some((0, 0, 70, 60)));
        selection.begin(point(70, 60));
        selection.end(point(1000, 1000));
        assert_eq!(bounds(selection.confirmed_rect()), Some((0, 0, 100, 80)));
    }

    #[test]
    fn grabbing_near_an_edge_does_not_make_it_jump() {
        let mut selection = ready();
        selection.begin(point(17, 40));
        selection.end(point(17, 40));
        assert_eq!(bounds(selection.confirmed_rect()), Some((20, 20, 70, 60)));
    }

    #[test]
    fn clicking_outside_starts_a_new_selection_and_tiny_drags_allow_retry() {
        let mut selection = ready();
        selection.begin(point(90, 70));
        selection.end(point(92, 72));
        assert!(selection.confirmed_rect().is_none());
        selection.begin(point(0, 0));
        selection.end(point(10, 10));
        assert_eq!(bounds(selection.confirmed_rect()), Some((0, 0, 10, 10)));
    }

    #[test]
    fn both_sides_of_a_minimum_size_selection_remain_reachable() {
        let mut selection = Selection::new(100, 80);
        selection.begin(point(20, 20));
        selection.end(point(23, 23));
        assert_eq!(selection.hit_test(point(20, 20)), Hit::TopLeft);
        assert_eq!(selection.hit_test(point(23, 23)), Hit::BottomRight);
    }

    fn window() -> RECT {
        RECT {
            left: 10,
            top: 10,
            right: 90,
            bottom: 70,
        }
    }

    #[test]
    fn window_preview_follows_hover_without_becoming_an_editable_selection() {
        let mut selection = Selection::new(100, 80);
        assert!(selection.preview_window(Some(window())));
        assert!(!selection.preview_window(Some(window())));
        assert_eq!(bounds(selection.rect()), Some((10, 10, 90, 70)));
        assert!(selection.confirmed_rect().is_none());
        assert!(!selection.show_handles());
        assert_eq!(selection.hit_test(point(40, 40)), Hit::Draw);
        assert!(selection.preview_window(None));
        assert!(selection.rect().is_none());
    }

    #[test]
    fn clicking_a_window_with_small_hand_jitter_locks_it_until_edited() {
        let mut selection = Selection::new(100, 80);
        selection.preview_window(Some(window()));
        selection.begin_with_window(point(40, 40), Some(window()), point(4, 4));
        assert!(selection.is_dragging());
        assert!(selection.confirmed_rect().is_none());
        selection.update(point(42, 39));
        selection.end(point(43, 41));
        assert_eq!(bounds(selection.confirmed_rect()), Some((10, 10, 90, 70)));
        assert!(selection.show_handles());
        assert!(!selection.preview_window(None));
        assert!(!selection.is_dragging());
        // A different hovered window cannot steal an interior move or edge edit.
        let other = RECT {
            left: 0,
            top: 0,
            right: 30,
            bottom: 30,
        };
        selection.begin_with_window(point(40, 40), Some(other), point(4, 4));
        selection.end(point(45, 45));
        assert_eq!(bounds(selection.confirmed_rect()), Some((15, 15, 95, 75)));
        selection.begin_with_window(point(15, 40), Some(other), point(4, 4));
        selection.end(point(20, 40));
        assert_eq!(bounds(selection.confirmed_rect()), Some((20, 15, 95, 75)));
    }

    #[test]
    fn dragging_from_a_window_freely_selects_instead_of_snapping() {
        for (start, end) in [
            (point(20, 20), point(80, 60)),
            (point(80, 60), point(20, 20)),
        ] {
            let mut selection = Selection::new(100, 80);
            selection.begin_with_window(start, Some(window()), point(4, 4));
            // Covers a rapid gesture with no intermediate mouse-move event.
            selection.end(end);
            assert_eq!(bounds(selection.confirmed_rect()), Some((20, 20, 80, 60)));
        }
    }

    #[test]
    fn crossing_drag_threshold_then_returning_never_selects_the_whole_window() {
        let mut selection = Selection::new(100, 80);
        selection.begin_with_window(point(40, 40), Some(window()), point(4, 4));
        selection.update(point(60, 60));
        selection.end(point(43, 43));
        assert_eq!(bounds(selection.confirmed_rect()), Some((40, 40, 43, 43)));
    }

    #[test]
    fn clicking_outside_can_select_a_new_window_and_desktop_click_allows_retry() {
        let mut selection = ready();
        selection.begin_with_window(point(90, 70), Some(window()), point(4, 4));
        selection.end(point(90, 70));
        assert_eq!(bounds(selection.confirmed_rect()), Some((10, 10, 90, 70)));
        selection.begin_with_window(point(0, 0), None, point(4, 4));
        selection.end(point(0, 0));
        assert!(selection.rect().is_none());
        assert!(selection.preview_window(Some(window())));
        selection.begin_with_window(point(0, 0), None, point(4, 4));
        selection.end(point(30, 30));
        assert_eq!(bounds(selection.confirmed_rect()), Some((0, 0, 30, 30)));
    }

    #[test]
    fn hit_radius_scales_with_monitor_dpi() {
        let mut selection = Selection::new(200, 200);
        selection.begin(point(50, 50));
        selection.end(point(150, 150));

        // 10px away from the left edge (x = 40): outside 96 DPI radius (6px), inside 192 DPI radius (12px).
        assert_eq!(
            selection.hit_test_with_dpi(point(40, 100), |_| 96),
            Hit::Draw
        );
        assert_eq!(
            selection.hit_test_with_dpi(point(40, 100), |_| 192),
            Hit::Left
        );
        assert_eq!(
            selection.cursor_hit_with_dpi(point(40, 100), |_| 192),
            Hit::Left
        );
    }

    #[test]
    fn mixed_dpi_seam_clicks_resize_handles_and_edges_instead_of_reselecting() {
        let dpi_at = |p: POINT| if p.x < 300 { 96 } else { 192 };
        let mut original = Selection::new(800, 600);
        original.begin(point(301, 100));
        original.end(point(600, 500));

        for (click, hit, expected) in [
            (point(294, 100), Hit::TopLeft, (306, 105, 600, 500)),
            (point(294, 300), Hit::Left, (306, 100, 600, 500)),
            (point(294, 200), Hit::Left, (306, 100, 600, 500)),
        ] {
            let mut selection = original;
            assert_eq!(dpi_at(click), 96);
            assert_eq!(selection.hit_test_with_dpi(click, dpi_at), hit);
            assert_eq!(selection.cursor_hit_with_dpi(click, dpi_at), hit);
            selection.begin_with_window_and_dpi(click, Some(window()), point(4, 4), dpi_at);
            assert_eq!(selection.cursor_hit_with_dpi(point(0, 0), dpi_at), hit);
            selection.end(point(click.x + 5, click.y + 5));
            assert_eq!(bounds(selection.confirmed_rect()), Some(expected));
        }
        assert_eq!(
            original.hit_test_with_dpi(point(288, 300), dpi_at),
            Hit::Draw
        );
    }

    #[test]
    fn midpoint_handle_keeps_its_dpi_across_a_seam_inside_the_selection() {
        // The pointer is inside the selection on the 96 DPI side of a 192 DPI handle.
        for horizontal in [false, true] {
            let dpi_at = |p: POINT| {
                if (if horizontal { p.y } else { p.x }) < 300 {
                    96
                } else {
                    192
                }
            };
            let (start, end, click, expected) = if horizontal {
                (point(200, 200), point(400, 402), point(207, 294), Hit::Left)
            } else {
                (point(200, 200), point(402, 400), point(294, 207), Hit::Top)
            };
            let mut selection = Selection::new(800, 600);
            selection.begin(start);
            selection.end(end);
            assert_eq!(dpi_at(click), 96);
            assert_eq!(selection.hit_test_with_dpi(click, dpi_at), expected);
            selection.begin_with_window_and_dpi(click, None, point(4, 4), dpi_at);
            selection.end(click);
            assert_eq!(
                bounds(selection.confirmed_rect()),
                Some((start.x, start.y, end.x, end.y))
            );
        }
    }

    #[test]
    fn loupe_stays_on_the_resized_edge_when_the_pointer_passes_a_corner() {
        for (grab, pointer, expected) in [
            (point(70, 40), point(85, 75), point(84, 59)),
            (point(20, 40), point(8, 10), point(8, 20)),
            (point(45, 60), point(90, 70), point(69, 69)),
            (point(45, 20), point(5, 10), point(20, 10)),
        ] {
            let mut selection = ready();
            selection.begin(grab);
            selection.update(pointer);
            assert_eq!(selection.loupe_anchor(pointer), Some(expected));
        }
    }

    #[test]
    fn loupe_anchors_to_pointer_before_confirmation_and_to_resized_edges_during_resize() {
        let mut selection = Selection::new(400, 300);
        assert_eq!(selection.loupe_anchor(point(75, 60)), Some(point(75, 60)));

        // Hovering a window preview before confirming keeps the loupe at the pointer.
        assert!(selection.preview_window(Some(RECT {
            left: 20,
            top: 20,
            right: 200,
            bottom: 160,
        })));
        assert_eq!(selection.loupe_anchor(point(80, 70)), Some(point(80, 70)));

        // Pressing before crossing the drag threshold keeps the loupe visible.
        selection.begin_with_window(point(50, 50), Some(window()), point(4, 4));
        assert_eq!(selection.loupe_anchor(point(51, 51)), Some(point(51, 51)));

        // Free-dragging a region keeps the loupe visible until released.
        selection.update(point(180, 140));
        assert_eq!(
            selection.loupe_anchor(point(180, 140)),
            Some(point(180, 140))
        );
        selection.end(point(180, 140));
        assert_eq!(selection.loupe_anchor(point(180, 140)), None);

        // Grabbing the right edge 4 px off-center still anchors the loupe to the actual edge (right - 1).
        selection.begin(point(184, 95));
        assert_eq!(selection.loupe_anchor(point(184, 95)), Some(point(179, 95)));
        selection.update(point(204, 110));
        assert_eq!(
            selection.loupe_anchor(point(204, 110)),
            Some(point(199, 110))
        );
        selection.end(point(204, 110));
        assert_eq!(selection.loupe_anchor(point(204, 110)), None);

        // Grabbing the bottom-right corner 4 px off-center anchors both axes to the actual corner.
        selection.begin(point(204, 144));
        assert_eq!(
            selection.loupe_anchor(point(204, 144)),
            Some(point(199, 139))
        );
        selection.update(point(214, 154));
        assert_eq!(
            selection.loupe_anchor(point(214, 154)),
            Some(point(209, 149))
        );
        selection.end(point(214, 154));
        assert_eq!(selection.loupe_anchor(point(214, 154)), None);

        // Moving the whole selection keeps the loupe hidden.
        selection.begin(point(120, 100));
        assert_eq!(selection.loupe_anchor(point(120, 100)), None);
        selection.update(point(140, 110));
        assert_eq!(selection.loupe_anchor(point(140, 110)), None);
        selection.end(point(140, 110));
        assert_eq!(selection.loupe_anchor(point(140, 110)), None);

        // Clicking outside to start a fresh selection shows the loupe again.
        selection.begin_with_window(point(10, 10), None, point(4, 4));
        assert_eq!(selection.loupe_anchor(point(10, 10)), Some(point(10, 10)));
    }
}
