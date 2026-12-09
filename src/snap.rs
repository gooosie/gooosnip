//! Frozen top-level window geometry, in physical screenshot coordinates.
use std::{collections::HashSet, mem::size_of};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
    UI::WindowsAndMessaging::*,
};

#[derive(Default)]
pub(crate) struct WindowTargets {
    // Front to back. No HWND is retained after the snapshot, so closed or reused
    // handles cannot affect selection while the frozen overlay is visible.
    rects: Vec<RECT>,
}

impl WindowTargets {
    pub(crate) fn snapshot(x: i32, y: i32, width: i32, height: i32) -> Self {
        let mut targets = Self::default();
        let mut visited = HashSet::new();
        let mut current = unsafe { GetTopWindow(None) };
        while let Ok(hwnd) = current {
            // Windows may disappear or reorder during enumeration. Bound the
            // traversal and reject repeats rather than risking a GetWindow loop.
            if visited.len() >= 16_384 || !visited.insert(hwnd.0 as usize) {
                break;
            }
            current = unsafe { GetWindow(hwnd, GW_HWNDNEXT) };
            if let Some(rect) = unsafe { visible_frame(hwnd) }
                .and_then(|rect| local_rect(rect, x, y, width, height))
            {
                targets.rects.push(rect);
            }
        }
        targets
    }

    pub(crate) fn at(&self, point: POINT) -> Option<RECT> {
        self.rects.iter().copied().find(|rect| {
            point.x >= rect.left
                && point.x < rect.right
                && point.y >= rect.top
                && point.y < rect.bottom
        })
    }
}

unsafe fn visible_frame(hwnd: HWND) -> Option<RECT> {
    if !IsWindowVisible(hwnd).as_bool()
        || IsIconic(hwnd).as_bool()
        || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0
    {
        return None;
    }
    let mut class = [0u16; 256];
    let length = GetClassNameW(hwnd, &mut class) as usize;
    if excluded_class(&class[..length]) {
        return None;
    }
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        (&mut cloaked as *mut u32).cast(),
        size_of::<u32>() as u32,
    );
    if cloaked != 0 {
        return None;
    }
    let mut rect = RECT::default();
    // DWM bounds exclude invisible resize borders and are already physical
    // pixels. The process's Per-Monitor V2 context makes the fallback match.
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut rect as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    )
    .is_err()
        && GetWindowRect(hwnd, &mut rect).is_err()
    {
        return None;
    }
    Some(rect)
}

fn excluded_class(class: &[u16]) -> bool {
    [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "tooltips_class32",
        "gooosnip.FrozenOverlay",
    ]
    .iter()
    .any(|excluded| class.iter().copied().eq(excluded.encode_utf16()))
}

fn local_rect(rect: RECT, x: i32, y: i32, width: i32, height: i32) -> Option<RECT> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let local_x = |value: i32| (i64::from(value) - i64::from(x)).clamp(0, i64::from(width)) as i32;
    let local_y = |value: i32| (i64::from(value) - i64::from(y)).clamp(0, i64::from(height)) as i32;
    let rect = RECT {
        left: local_x(rect.left),
        top: local_y(rect.top),
        right: local_x(rect.right),
        bottom: local_y(rect.bottom),
    };
    (rect.right - rect.left >= 3 && rect.bottom - rect.top >= 3).then_some(rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn overlapping_windows_choose_frontmost_and_use_exclusive_edges() {
        let front = rect(30, 30, 80, 80);
        let back = rect(10, 10, 100, 100);
        let targets = WindowTargets {
            rects: vec![front, back],
        };
        assert_eq!(targets.at(POINT { x: 40, y: 40 }), Some(front));
        assert_eq!(targets.at(POINT { x: 80, y: 80 }), Some(back));
        assert_eq!(targets.at(POINT { x: 100, y: 50 }), None);
    }

    #[test]
    fn physical_bounds_support_negative_origins_and_clip_offscreen_windows() {
        assert_eq!(
            local_rect(rect(-1400, -400, -600, 300), -1600, -900, 3200, 1800),
            Some(rect(200, 500, 1000, 1200))
        );
        assert_eq!(
            local_rect(rect(-2000, -1000, -600, 300), -1600, -900, 3200, 1800),
            Some(rect(0, 0, 1000, 1200))
        );
        assert_eq!(
            local_rect(rect(1600, 0, 2000, 500), -1600, -900, 3200, 1800),
            None
        );
        assert_eq!(local_rect(rect(0, 0, 2, 200), 0, 0, 3200, 1800), None);
        assert_eq!(
            local_rect(
                rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
                -1600,
                -900,
                3200,
                1800
            ),
            Some(rect(0, 0, 3200, 1800))
        );
    }

    #[test]
    fn desktop_taskbar_tooltips_and_capture_overlay_are_excluded() {
        for class in [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "tooltips_class32",
            "gooosnip.FrozenOverlay",
        ] {
            assert!(excluded_class(&class.encode_utf16().collect::<Vec<_>>()));
        }
        assert!(!excluded_class(
            &"gooosnip.PinnedImage".encode_utf16().collect::<Vec<_>>()
        ));
        assert!(!excluded_class(
            &"ApplicationFrameWindow".encode_utf16().collect::<Vec<_>>()
        ));
    }

    #[test]
    #[ignore = "Briefly shows two overlapping windows to verify the real desktop Z-order."]
    fn native_snapshot_uses_visible_physical_frames_and_front_to_back_order(
    ) -> windows::core::Result<()> {
        use windows::{
            core::w,
            Win32::{Graphics::Dwm::DwmFlush, UI::HiDpi::*},
        };
        struct DpiGuard(DPI_AWARENESS_CONTEXT);
        impl Drop for DpiGuard {
            fn drop(&mut self) {
                unsafe {
                    SetThreadDpiAwarenessContext(self.0);
                }
            }
        }
        let _dpi = DpiGuard(unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        });
        let back = crate::Window(unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("snip snap back test"),
                WS_POPUP,
                80,
                80,
                260,
                180,
                None,
                None,
                None,
                None,
            )?
        });
        let front = crate::Window(unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("snip snap front test"),
                WS_POPUP,
                100,
                100,
                160,
                120,
                None,
                None,
                None,
                None,
            )?
        });
        unsafe {
            SetWindowPos(
                back.0,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
            SetWindowPos(
                front.0,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
            DwmFlush()?;
        }
        let targets = WindowTargets::snapshot(0, 0, 1920, 1080);
        let back_rect = unsafe { visible_frame(back.0) }.unwrap();
        let front_rect = unsafe { visible_frame(front.0) }.unwrap();
        assert_eq!(back_rect, rect(80, 80, 340, 260));
        assert_eq!(front_rect, rect(100, 100, 260, 220));
        let point = POINT { x: 150, y: 150 };
        assert_eq!(targets.at(point), Some(front_rect));
        unsafe {
            let _ = ShowWindow(front.0, SW_HIDE);
        }
        assert!(unsafe { visible_frame(front.0) }.is_none());
        // The old snapshot stays frozen even after the real window is hidden.
        assert_eq!(targets.at(point), Some(front_rect));
        let remaining = WindowTargets::snapshot(0, 0, 1920, 1080);
        // Another desktop window can be promoted when the foreground fixture
        // is hidden. Verify visibility independently of that external Z-order.
        assert!(remaining.rects.contains(&back_rect));
        assert!(!remaining.rects.contains(&front_rect));
        unsafe {
            SetWindowLongPtrW(
                back.0,
                GWL_EXSTYLE,
                (WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT).0 as isize,
            );
        }
        assert!(unsafe { visible_frame(back.0) }.is_none());
        Ok(())
    }
}
