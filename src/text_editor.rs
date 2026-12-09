//! Content-based bounds for the native text editor, in physical screenshot pixels.
use windows::{
    core::{Error, Result},
    Win32::{
        Foundation::{POINT, RECT},
        Graphics::Gdi::*,
    },
};

pub(crate) struct Metrics {
    pub(crate) width: i32,
    pub(crate) lines: i32,
    pub(crate) line_height: i32,
}

struct MeasureDc(HDC);
impl Drop for MeasureDc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}
struct SelectedFont {
    dc: HDC,
    previous: HGDIOBJ,
}
impl Drop for SelectedFont {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
        }
    }
}

pub(crate) fn measure(font: HFONT, text: &str) -> Result<Metrics> {
    let dc = MeasureDc(unsafe { CreateCompatibleDC(None) });
    if dc.0.is_invalid() {
        return Err(Error::from_win32());
    }
    let previous = unsafe { SelectObject(dc.0, font) };
    if previous.is_invalid() {
        return Err(Error::from_win32());
    }
    let _font = SelectedFont { dc: dc.0, previous };
    let mut metrics = TEXTMETRICW::default();
    unsafe {
        GetTextMetricsW(dc.0, &mut metrics).ok()?;
    }
    let mut width = 0;
    let mut lines = 0;
    for line in text.split('\n') {
        let line: Vec<u16> = line.trim_end_matches('\r').encode_utf16().collect();
        if !line.is_empty() {
            let mut size = windows::Win32::Foundation::SIZE::default();
            unsafe {
                GetTextExtentPoint32W(dc.0, &line, &mut size).ok()?;
            }
            width = width.max(size.cx);
        }
        lines += 1;
    }
    Ok(Metrics {
        width,
        lines,
        line_height: metrics.tmHeight + metrics.tmExternalLeading,
    })
}

pub(crate) fn bounds(
    crop: RECT,
    origin: POINT,
    metrics: &Metrics,
    font_pixels: i32,
    dpi: i32,
) -> RECT {
    let scaled = |n: i32| (n * dpi.clamp(96, 768) / 96).max(1);
    let left = origin.x.clamp(crop.left, crop.right - 1);
    let top = origin.y.clamp(crop.top, crop.bottom - 1);
    let initial_width = ((crop.right - crop.left) / 3).clamp(scaled(80), scaled(160));
    let width = metrics
        .width
        .saturating_add(font_pixels / 6 + scaled(12))
        .max(initial_width)
        .min(crop.right - left);
    let height = metrics
        .line_height
        .max(1)
        .saturating_mul(metrics.lines.max(1))
        .saturating_add(scaled(6))
        .min(crop.bottom - top);
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn metrics(width: i32, lines: i32) -> Metrics {
        Metrics {
            width,
            lines,
            line_height: 30,
        }
    }

    #[test]
    fn empty_editor_is_one_line_and_initial_width_tracks_crop_and_dpi() {
        for dpi in [96, 120, 192] {
            let crop = RECT {
                left: 30,
                top: 40,
                right: 1030,
                bottom: 740,
            };
            let origin = POINT { x: 100, y: 100 };
            let large = bounds(crop, origin, &metrics(0, 1), 24, dpi);
            let small = bounds(RECT { right: 330, ..crop }, origin, &metrics(0, 1), 24, dpi);
            assert!(small.right - small.left < large.right - large.left);
            assert!(large.bottom - large.top < 60);
            assert!(large.right - large.left <= 160 * dpi / 96);
        }
    }

    #[test]
    fn content_grows_and_shrinks_without_crossing_crop_edges() {
        let crop = RECT {
            left: 0,
            top: 0,
            right: 640,
            bottom: 400,
        };
        let origin = POINT { x: 100, y: 100 };
        let empty = bounds(crop, origin, &metrics(0, 1), 24, 96);
        let long = bounds(crop, origin, &metrics(350, 1), 24, 96);
        let multiline = bounds(crop, origin, &metrics(350, 3), 24, 96);
        assert!(long.right > empty.right);
        assert_eq!(long.bottom, empty.bottom);
        assert!(multiline.bottom > long.bottom);
        assert_eq!(bounds(crop, origin, &metrics(0, 1), 24, 96), empty);
        let capped = bounds(crop, origin, &metrics(i32::MAX, 1000), 24, 96);
        assert_eq!((capped.right, capped.bottom), (640, 400));
        let corner = bounds(crop, POINT { x: 639, y: 399 }, &metrics(0, 1), 24, 192);
        assert_eq!(
            (corner.right - corner.left, corner.bottom - corner.top),
            (1, 1)
        );
    }
}
