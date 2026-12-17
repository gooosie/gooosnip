use crate::annotation::Tool;
use windows::Win32::Foundation::{POINT, RECT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Select,
    Rectangle,
    Arrow,
    Pen,
    Text,
    Redact,
    Undo,
    Ocr,
    Copy,
    Pin,
    Save,
    Cancel,
    Color(usize),
    Weight(usize),
    Clear,
    OcrSelectAll,
    OcrCopyText,
}

impl Action {
    pub(crate) fn tool(self) -> Option<Tool> {
        match self {
            Self::Select => Some(Tool::Select),
            Self::Rectangle => Some(Tool::Rectangle),
            Self::Arrow => Some(Tool::Arrow),
            Self::Pen => Some(Tool::Pen),
            Self::Text => Some(Tool::Text),
            Self::Redact => Some(Tool::Redact),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        use crate::i18n;
        match self {
            Self::Select => i18n::tool_select(),
            Self::Rectangle => i18n::tool_rectangle(),
            Self::Arrow => i18n::tool_arrow(),
            Self::Pen => i18n::tool_pen(),
            Self::Text => i18n::tool_text(),
            Self::Redact => i18n::tool_redact(),
            Self::Undo => i18n::tool_undo(),
            Self::Ocr => i18n::tool_ocr(),
            Self::Copy => i18n::tool_copy(),
            Self::Pin => i18n::tool_pin(),
            Self::Save => i18n::tool_save(),
            Self::Cancel => i18n::tool_cancel(),
            Self::Color(index) => i18n::color_name(index),
            Self::Weight(index) => i18n::weight_name(index),
            Self::Clear => i18n::tool_clear(),
            Self::OcrSelectAll => i18n::ocr_select_all_tip(),
            Self::OcrCopyText => i18n::ocr_copy_tip_default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ToolbarConfig {
    pub(crate) annotation_options: bool,
    pub(crate) ocr_available: bool,
    pub(crate) ocr_active: bool,
}

pub(crate) struct Toolbar {
    pub(crate) bounds: RECT,
    pub(crate) monitor: RECT,
    pub(crate) dpi: i32,
    pub(crate) buttons: Vec<(Action, RECT)>,
    pub(crate) dividers: Vec<RECT>,
    pub(crate) ocr_status_rect: Option<RECT>,
}

impl Toolbar {
    #[cfg(test)]
    pub(crate) fn new(selection: RECT, monitor: RECT, dpi: i32) -> Self {
        Self::with_config(
            selection,
            monitor,
            dpi,
            ToolbarConfig {
                ocr_available: true,
                ..Default::default()
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn with_options(selection: RECT, monitor: RECT, dpi: i32, options: bool) -> Self {
        Self::with_config(
            selection,
            monitor,
            dpi,
            ToolbarConfig {
                annotation_options: options,
                ocr_available: true,
                ocr_active: false,
            },
        )
    }

    pub(crate) fn with_config(
        selection: RECT,
        monitor: RECT,
        dpi: i32,
        config: ToolbarConfig,
    ) -> Self {
        let dpi = dpi.clamp(96, 768);
        let scaled = |value: i32| (value * dpi / 96).max(1);
        let padding = scaled(4).min((monitor.right - monitor.left).max(1) / 4);
        let gap = scaled(8);
        let button_gap = scaled(4);
        let divider_gap = scaled(11);

        let mut row1 = Vec::with_capacity(12);
        row1.extend_from_slice(&[
            Action::Rectangle,
            Action::Arrow,
            Action::Pen,
            Action::Text,
            Action::Redact,
            Action::Select,
            Action::Undo,
        ]);
        if config.ocr_available {
            row1.push(Action::Ocr);
        }
        row1.extend_from_slice(&[Action::Pin, Action::Save, Action::Cancel, Action::Copy]);
        let output_group_start = if config.ocr_available {
            Action::Ocr
        } else {
            Action::Pin
        };

        let count = row1.len() as i32;
        let has_second_row = config.annotation_options || config.ocr_active;
        let ideal_width =
            padding * 2 + count * scaled(30) + button_gap * (count - 3) + divider_gap * 2;
        let width = ideal_width.min(monitor.right - monitor.left);
        let height = (padding * 2 + scaled(30) + if has_second_row { scaled(38) } else { 0 })
            .min(monitor.bottom - monitor.top);
        let left = (selection.right - width).clamp(monitor.left, monitor.right - width);
        let top = (if selection.bottom + gap + height <= monitor.bottom {
            selection.bottom + gap
        } else if selection.top - gap - height >= monitor.top {
            selection.top - gap - height
        } else {
            selection.bottom - gap - height
        })
        .clamp(monitor.top, monitor.bottom - height);
        let bounds = RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
        let extra_divider = if width >= ideal_width {
            divider_gap - button_gap
        } else {
            0
        };
        let actual_gap =
            button_gap.min(((width - padding * 2 - count).max(0) / (count - 1)).max(0));
        let button_width =
            ((width - padding * 2 - actual_gap * (count - 1) - extra_divider * 2) / count).max(1);
        let row_height = scaled(30).min((height - padding * 2).max(1));
        let mut x = left + padding;
        let mut buttons = Vec::new();
        let mut dividers = Vec::new();
        for action in row1 {
            // Separate annotation tools & undo from secondary outputs (OCR / Pin / Save),
            // and separate those from the final decision pair (Cancel / Copy).
            if (action == output_group_start || action == Action::Cancel) && extra_divider > 0 {
                let dx = x - actual_gap + (actual_gap + extra_divider) / 2;
                dividers.push(RECT {
                    left: dx,
                    top: top + scaled(10),
                    right: dx + scaled(1),
                    bottom: top + padding + row_height - scaled(6),
                });
                x += extra_divider;
            }
            buttons.push((
                action,
                RECT {
                    left: x,
                    top: top + padding,
                    right: (x + button_width).min(bounds.right),
                    bottom: top + padding + row_height,
                },
            ));
            x += button_width + actual_gap;
        }

        let mut ocr_status_rect = None;
        if has_second_row && height >= padding * 2 + row_height + scaled(20) {
            let sep_y = top + padding + row_height + scaled(4);
            let sep_inset = scaled(8).min((width / 4).max(1));
            dividers.push(RECT {
                left: left + sep_inset,
                top: sep_y,
                right: bounds.right - sep_inset,
                bottom: sep_y + scaled(1),
            });

            let opt_top = sep_y + scaled(5);
            let opt_bottom = (bounds.bottom - padding).max(opt_top + 1);
            let inner_w = (width - padding * 2).max(1);

            if config.ocr_active {
                // Unified OCR Row 2: [ concise status text ] [ All ] [ Copy Text / Copy All ]
                let copy_w = scaled(86).min((inner_w * 3 / 5).max(1));
                let all_w = scaled(52).min(((inner_w - copy_w - button_gap).max(1) / 2).max(1));
                let copy_left = (bounds.right - padding - copy_w).max(left + padding);
                let all_right = (copy_left - button_gap).max(left + padding);
                let all_left = (all_right - all_w).max(left + padding);

                if all_right > all_left {
                    buttons.push((
                        Action::OcrSelectAll,
                        RECT {
                            left: all_left,
                            top: opt_top,
                            right: all_right,
                            bottom: opt_bottom,
                        },
                    ));
                }
                buttons.push((
                    Action::OcrCopyText,
                    RECT {
                        left: copy_left,
                        top: opt_top,
                        right: (copy_left + copy_w).min(bounds.right - padding),
                        bottom: opt_bottom,
                    },
                ));

                let status_left = left + padding + scaled(6);
                let status_right = all_left - scaled(8);
                if status_right > status_left + scaled(16) {
                    ocr_status_rect = Some(RECT {
                        left: status_left,
                        top: opt_top,
                        right: status_right,
                        bottom: opt_bottom,
                    });
                }
            } else if config.annotation_options {
                let color_w = scaled(26);
                let color_gap = scaled(4);
                let weight_w = scaled(28);
                let weight_gap = scaled(4);
                let clear_w = scaled(30);
                let group_gap = scaled(13);
                let structured_w = color_w * 5
                    + color_gap * 4
                    + group_gap
                    + weight_w * 3
                    + weight_gap * 2
                    + group_gap
                    + clear_w;

                if inner_w >= structured_w {
                    let mut ox = left + padding;
                    for index in 0..5 {
                        buttons.push((
                            Action::Color(index),
                            RECT {
                                left: ox,
                                top: opt_top,
                                right: ox + color_w,
                                bottom: opt_bottom,
                            },
                        ));
                        ox += color_w + color_gap;
                    }
                    let div1_x = ox - color_gap + group_gap / 2;
                    let v_inset = scaled(5);
                    dividers.push(RECT {
                        left: div1_x,
                        top: opt_top + v_inset,
                        right: div1_x + scaled(1),
                        bottom: (opt_bottom - v_inset).max(opt_top + v_inset + 1),
                    });
                    ox += group_gap - color_gap;

                    for index in 0..3 {
                        buttons.push((
                            Action::Weight(index),
                            RECT {
                                left: ox,
                                top: opt_top,
                                right: ox + weight_w,
                                bottom: opt_bottom,
                            },
                        ));
                        ox += weight_w + weight_gap;
                    }

                    // Keep Clear grouped with annotation controls on the left so
                    // it never sits directly beneath the primary Copy CTA.
                    let div2_x = ox - weight_gap + group_gap / 2;
                    dividers.push(RECT {
                        left: div2_x,
                        top: opt_top + v_inset,
                        right: div2_x + scaled(1),
                        bottom: (opt_bottom - v_inset).max(opt_top + v_inset + 1),
                    });
                    ox += group_gap - weight_gap;
                    buttons.push((
                        Action::Clear,
                        RECT {
                            left: ox,
                            top: opt_top,
                            right: ox + clear_w,
                            bottom: opt_bottom,
                        },
                    ));
                } else {
                    let actions = [
                        Action::Color(0),
                        Action::Color(1),
                        Action::Color(2),
                        Action::Color(3),
                        Action::Color(4),
                        Action::Weight(0),
                        Action::Weight(1),
                        Action::Weight(2),
                        Action::Clear,
                    ];
                    let cell_width = (inner_w / actions.len() as i32).max(1);
                    for (index, action) in actions.into_iter().enumerate() {
                        let x = left + padding + index as i32 * cell_width;
                        buttons.push((
                            action,
                            RECT {
                                left: x,
                                top: opt_top,
                                right: (x + cell_width).min(bounds.right),
                                bottom: opt_bottom,
                            },
                        ));
                    }
                }
            }
        }

        Self {
            bounds,
            monitor,
            dpi,
            buttons,
            dividers,
            ocr_status_rect,
        }
    }

    pub(crate) fn contains(&self, point: POINT) -> bool {
        contains(self.bounds, point)
    }

    pub(crate) fn hit_test(&self, point: POINT) -> Option<Action> {
        self.buttons
            .iter()
            .find_map(|(action, rect)| contains(*rect, point).then_some(*action))
    }
}

pub(crate) fn contains(rect: RECT, point: POINT) -> bool {
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_prefers_below_and_moves_above_near_the_bottom() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        let selection = RECT {
            left: 100,
            top: 100,
            right: 500,
            bottom: 400,
        };
        let below = Toolbar::new(selection, monitor, 96);
        assert!(below.bounds.top > selection.bottom);
        let selection = RECT {
            bottom: 598,
            ..selection
        };
        let above = Toolbar::new(selection, monitor, 96);
        assert!(above.bounds.bottom < selection.top);
    }

    #[test]
    fn button_hits_exclude_padding_and_preserve_the_selection_area() {
        let toolbar = Toolbar::new(
            RECT {
                left: 100,
                top: 100,
                right: 500,
                bottom: 400,
            },
            RECT {
                left: 0,
                top: 0,
                right: 800,
                bottom: 600,
            },
            144,
        );
        for (action, rect) in toolbar.buttons.iter().copied() {
            assert_eq!(
                toolbar.hit_test(POINT {
                    x: (rect.left + rect.right) / 2,
                    y: (rect.top + rect.bottom) / 2
                }),
                Some(action)
            );
        }
        let padding = POINT {
            x: toolbar.bounds.left,
            y: toolbar.bounds.top,
        };
        assert!(toolbar.contains(padding));
        assert_eq!(toolbar.hit_test(padding), None);
        assert_eq!(toolbar.hit_test(POINT { x: 200, y: 200 }), None);
    }

    #[test]
    fn full_screen_selection_keeps_the_toolbar_inside_monitor_bounds() {
        let monitor = RECT {
            left: 1920,
            top: 200,
            right: 3840,
            bottom: 1280,
        };
        let toolbar = Toolbar::new(monitor, monitor, 192);
        assert!(toolbar.bounds.left >= monitor.left && toolbar.bounds.right <= monitor.right);
        assert!(toolbar.bounds.top >= monitor.top && toolbar.bounds.bottom <= monitor.bottom);
    }

    #[test]
    fn ocr_button_is_hidden_when_no_ocr_backend_is_available() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        let selection = RECT {
            left: 100,
            top: 100,
            right: 500,
            bottom: 400,
        };
        let without_ocr = Toolbar::with_config(selection, monitor, 96, ToolbarConfig::default());
        assert!(!without_ocr
            .buttons
            .iter()
            .any(|(action, _)| *action == Action::Ocr));
        let with_ocr = Toolbar::with_config(
            selection,
            monitor,
            96,
            ToolbarConfig {
                ocr_available: true,
                ocr_active: true,
                ..Default::default()
            },
        );
        assert!(with_ocr
            .buttons
            .iter()
            .any(|(action, _)| *action == Action::Ocr));
        assert!(with_ocr
            .buttons
            .iter()
            .any(|(action, _)| *action == Action::OcrCopyText));
        assert!(with_ocr
            .buttons
            .iter()
            .any(|(action, _)| *action == Action::OcrSelectAll));
        assert!(with_ocr.ocr_status_rect.is_some());
    }

    #[test]
    fn annotation_options_stay_inside_monitors_and_each_control_can_be_clicked() {
        for dpi in [96, 144, 192] {
            for monitor in [
                RECT {
                    left: 0,
                    top: 0,
                    right: 800,
                    bottom: 600,
                },
                RECT {
                    left: 1920,
                    top: 0,
                    right: 3840,
                    bottom: 1080,
                },
                RECT {
                    left: 0,
                    top: 0,
                    right: 200,
                    bottom: 160,
                },
            ] {
                let toolbar = Toolbar::with_options(monitor, monitor, dpi, true);
                for (action, rect) in &toolbar.buttons {
                    assert!(rect.left >= monitor.left && rect.right <= monitor.right);
                    assert!(rect.top >= monitor.top && rect.bottom <= monitor.bottom);
                    assert_eq!(
                        toolbar.hit_test(POINT {
                            x: (rect.left + rect.right) / 2,
                            y: (rect.top + rect.bottom) / 2
                        }),
                        Some(*action)
                    );
                }
                assert!(toolbar
                    .buttons
                    .iter()
                    .any(|(action, _)| *action == Action::Color(4)));
                assert!(toolbar
                    .buttons
                    .iter()
                    .any(|(action, _)| *action == Action::Clear));
            }
        }
    }

    #[test]
    fn row1_follows_workflow_order_with_two_dividers_and_clear_stays_away_from_copy() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        let selection = RECT {
            left: 100,
            top: 100,
            right: 500,
            bottom: 400,
        };
        let with_ocr = Toolbar::new(selection, monitor, 96);
        let row1: Vec<Action> = with_ocr.buttons.iter().map(|(a, _)| *a).collect();
        assert_eq!(
            row1,
            vec![
                Action::Rectangle,
                Action::Arrow,
                Action::Pen,
                Action::Text,
                Action::Redact,
                Action::Select,
                Action::Undo,
                Action::Ocr,
                Action::Pin,
                Action::Save,
                Action::Cancel,
                Action::Copy,
            ]
        );
        assert_eq!(with_ocr.dividers.len(), 2);

        let without_ocr = Toolbar::with_config(selection, monitor, 96, ToolbarConfig::default());
        assert_eq!(without_ocr.dividers.len(), 2);
        assert_eq!(
            without_ocr.buttons.last().map(|(a, _)| *a),
            Some(Action::Copy)
        );

        let with_opts = Toolbar::with_options(selection, monitor, 96, true);
        let copy_rect = with_opts
            .buttons
            .iter()
            .find(|(a, _)| *a == Action::Copy)
            .unwrap()
            .1;
        let clear_rect = with_opts
            .buttons
            .iter()
            .find(|(a, _)| *a == Action::Clear)
            .unwrap()
            .1;
        assert!(clear_rect.right < copy_rect.left);
    }

    #[test]
    fn toolbar_records_clamped_dpi_and_scales_proportionally_for_each_monitor() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        let selection = RECT {
            left: 300,
            top: 200,
            right: 900,
            bottom: 600,
        };
        let secondary_96 = Toolbar::new(selection, monitor, 96);
        let primary_192 = Toolbar::new(selection, monitor, 192);
        let clamped_low = Toolbar::new(selection, monitor, 48);

        assert_eq!(secondary_96.dpi, 96);
        assert_eq!(primary_192.dpi, 192);
        assert_eq!(clamped_low.dpi, 96);
        assert_eq!(
            (primary_192.bounds.right - primary_192.bounds.left),
            (secondary_96.bounds.right - secondary_96.bounds.left) * 2
        );
        assert_eq!(
            (primary_192.bounds.bottom - primary_192.bounds.top),
            (secondary_96.bounds.bottom - secondary_96.bounds.top) * 2
        );
    }
}
