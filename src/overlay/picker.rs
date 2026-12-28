//! The cursor and loupe use physical capture coordinates, even across monitors.
//! Neither is painted into the bitmap that gets saved, pinned or copied.
use super::*;
use crate::{theme::Rgb, toolbar::contains};
use std::time::{Duration, Instant};

const COPY_FAILED_DURATION: Duration = Duration::from_millis(1200);

fn pixel(pixels: &[u8], width: i32, point: POINT) -> Option<Rgb> {
    if point.x < 0 || point.y < 0 || point.x >= width {
        return None;
    }
    let offset = (point.y as usize * width as usize + point.x as usize) * 4;
    let bgra = pixels.get(offset..offset + 4)?;
    Some(Rgb::new(bgra[2], bgra[1], bgra[0]))
}

#[inline]
fn scale_px(value: i32, dpi: i32) -> i32 {
    ((value * dpi + 48) / 96).max(1)
}

fn cursor_size_for_dpi(dpi: i32) -> usize {
    let raw = unsafe {
        windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(SM_CXCURSOR, dpi.clamp(96, 768) as u32)
    };
    (((raw + 15) / 16) * 16).clamp(32, 128) as usize
}

struct CursorPair {
    size: usize,
    white: SelectionCursor,
    black: SelectionCursor,
}

impl CursorPair {
    fn new(size: usize) -> Result<Self> {
        Ok(Self {
            size,
            white: SelectionCursor::for_size(size, false)?,
            black: SelectionCursor::for_size(size, true)?,
        })
    }

    fn get(&self, dark: bool) -> HCURSOR {
        if dark {
            self.black.0
        } else {
            self.white.0
        }
    }
}

pub(super) struct Crosshairs {
    dark: Cell<bool>,
    pairs: RefCell<Vec<CursorPair>>,
}

impl Crosshairs {
    pub(super) fn new() -> Result<Self> {
        Ok(Self {
            dark: Cell::new(false),
            pairs: RefCell::new(vec![CursorPair::new(32)?]),
        })
    }

    pub(super) fn at(&self, state: &State, point: POINT) -> HCURSOR {
        let lit = state.selection.get().rect();
        let dpi = monitor_dpi_at(&state.screen, point);
        let surface = state.annotation_surface.borrow();
        let overlay = surface
            .as_ref()
            .filter(|s| Some(s.rect) == lit)
            .and_then(|s| {
                let w = s.rect.right - s.rect.left;
                let len = crate::capture::pixel_len(w, s.rect.bottom - s.rect.top).ok()?;
                let pixels = unsafe {
                    GdiFlush().ok().ok()?;
                    std::slice::from_raw_parts(s.bits.as_ptr(), len)
                };
                Some((s.rect, w, pixels))
            });
        let dark =
            dark_stroke_with_overlay(&state.screen, lit, overlay, point, dpi, self.dark.get());
        self.dark.set(dark);
        self.get_for_dpi(dpi, dark)
    }

    pub(super) fn get_for_dpi(&self, dpi: i32, dark: bool) -> HCURSOR {
        let size = cursor_size_for_dpi(dpi);
        let mut pairs = self.pairs.borrow_mut();
        if let Some(pair) = pairs.iter().find(|p| p.size == size) {
            return pair.get(dark);
        }
        if let Ok(pair) = CursorPair::new(size) {
            let handle = pair.get(dark);
            pairs.push(pair);
            return handle;
        }
        pairs[0].get(dark)
    }

    #[cfg(test)]
    pub(super) fn get(&self, dark: bool) -> HCURSOR {
        self.pairs.borrow()[0].get(dark)
    }
}

#[cfg(test)]
fn dark_stroke(screen: &CapturedScreen, lit: Option<RECT>, point: POINT, previous: bool) -> bool {
    dark_stroke_with_overlay(screen, lit, None, point, 96, previous)
}

// Sample along all four arms, not the center pixel, which can be a lone
// contrasting detail. Use a dead band to avoid flicker over midtones.
fn dark_stroke_with_overlay(
    screen: &CapturedScreen,
    lit: Option<RECT>,
    overlay: Option<(RECT, i32, &[u8])>,
    point: POINT,
    dpi: i32,
    previous: bool,
) -> bool {
    let mut sum = 0;
    let mut count = 0;
    for base in [-10, -7, -4, 4, 7, 10] {
        let offset = base * dpi.clamp(96, 768) / 96;
        for (dx, dy) in [(offset, 0), (0, offset)] {
            let p = POINT {
                x: point.x + dx,
                y: point.y + dy,
            };
            let sample = overlay
                .and_then(|(rect, width, pixels)| {
                    contains(rect, p).then(|| {
                        pixel(
                            pixels,
                            width,
                            POINT {
                                x: p.x - rect.left,
                                y: p.y - rect.top,
                            },
                        )
                    })?
                })
                .or_else(|| pixel(&screen.pixels, screen.width, p));
            if let Some(Rgb { r, g, b }) = sample {
                let luma = (54 * i32::from(r) + 183 * i32::from(g) + 19 * i32::from(b)) / 256;
                sum += if lit.is_some_and(|rect| contains(rect, p)) {
                    luma
                } else {
                    luma / 2
                };
                count += 1;
            }
        }
    }
    if count == 0 {
        return previous;
    }
    sum >= count * if previous { 108 } else { 148 }
}

struct SelectionCursor(HCURSOR);

impl SelectionCursor {
    fn for_size(size: usize, dark: bool) -> Result<Self> {
        // Match the monitor's native cursor size (multiple of 16) so Windows
        // never nearest-neighbor stretches the 1 px crosshair stroke or shifts
        // the transparent center aperture off the hotspot on HiDPI displays.
        let size = (size / 16 * 16).clamp(32, 128);
        let center = size / 2 - 1;
        let hole = (size / 32).max(1);
        let arm = size * 12 / 32;
        let outline_min = center - arm;
        let outline_max = center + arm;
        let stroke_min = outline_min + 1;
        let stroke_max = outline_max - 1;
        let stride = size / 8;
        let mut and_mask = vec![0xffu8; size * stride];
        let mut xor_mask = vec![0u8; size * stride];
        for y in 0..size {
            for x in 0..size {
                if x.abs_diff(center) <= hole && y.abs_diff(center) <= hole {
                    continue;
                }
                let outline = ((outline_min..=outline_max).contains(&x) && y.abs_diff(center) <= 1)
                    || ((outline_min..=outline_max).contains(&y) && x.abs_diff(center) <= 1);
                if !outline {
                    continue;
                }
                let index = y * stride + x / 8;
                let bit = 0x80u8 >> (x % 8);
                and_mask[index] &= !bit;
                let stroke = ((stroke_min..=stroke_max).contains(&x) && y == center)
                    || ((stroke_min..=stroke_max).contains(&y) && x == center);
                if stroke != dark {
                    xor_mask[index] |= bit;
                }
            }
        }
        Ok(Self(unsafe {
            CreateCursor(
                None,
                center as i32,
                center as i32,
                size as i32,
                size as i32,
                and_mask.as_ptr().cast(),
                xor_mask.as_ptr().cast(),
            )?
        }))
    }
}

impl Drop for SelectionCursor {
    fn drop(&mut self) {
        unsafe {
            if GetCursor() == self.0 {
                if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
                    SetCursor(arrow);
                }
            }
            let _ = DestroyCursor(self.0);
        }
    }
}

pub(super) struct LoupeFonts {
    pub(super) dpi: i32,
    hex: HFONT,
    rgb: HFONT,
    key: HFONT,
    hint: HFONT,
}

impl LoupeFonts {
    pub(super) fn for_dpi(dpi: i32) -> Result<Self> {
        let dpi = dpi.clamp(96, 768);
        let create = |px: i32, weight: FONT_WEIGHT, face: windows::core::PCWSTR| -> Result<HFONT> {
            let handle = unsafe {
                CreateFontW(
                    -scale_px(px, dpi),
                    0,
                    0,
                    0,
                    weight.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    CLEARTYPE_QUALITY.0 as u32,
                    DEFAULT_PITCH.0 as u32,
                    face,
                )
            };
            if handle.is_invalid() {
                return Err(Error::from_win32());
            }
            Ok(handle)
        };
        let hex = create(13, FW_SEMIBOLD, w!("Consolas"))?;
        let rgb = match create(11, FW_NORMAL, w!("Consolas")) {
            Ok(font) => font,
            Err(err) => {
                unsafe {
                    let _ = DeleteObject(hex);
                }
                return Err(err);
            }
        };
        let key = match create(11, FW_SEMIBOLD, w!("Segoe UI")) {
            Ok(font) => font,
            Err(err) => {
                unsafe {
                    let _ = DeleteObject(hex);
                    let _ = DeleteObject(rgb);
                }
                return Err(err);
            }
        };
        let hint = match create(11, FW_NORMAL, w!("Segoe UI")) {
            Ok(font) => font,
            Err(err) => {
                unsafe {
                    let _ = DeleteObject(hex);
                    let _ = DeleteObject(rgb);
                    let _ = DeleteObject(key);
                }
                return Err(err);
            }
        };
        Ok(Self {
            dpi,
            hex,
            rgb,
            key,
            hint,
        })
    }
}

impl Drop for LoupeFonts {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.hex);
            let _ = DeleteObject(self.rgb);
            let _ = DeleteObject(self.key);
            let _ = DeleteObject(self.hint);
        }
    }
}

const COLS: i32 = 13;
const ROWS: i32 = 9;

fn rects_overlap(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

#[derive(Clone, Copy)]
pub(super) struct Loupe {
    point: POINT,
    rect: RECT,
    dpi: i32,
    step: i32,
    color: Option<Rgb>,
    copy_failed_until: Option<Instant>,
}

impl Loupe {
    fn new(point: POINT, monitor: MonitorContext, avoid: Option<RECT>) -> Self {
        let MonitorContext { bounds, dpi } = monitor;
        let dpi = dpi.clamp(96, 768);
        let step = scale_px(12, dpi);
        let pad = scale_px(9, dpi);
        let grid_w = COLS * step + 1;
        let grid_h = ROWS * step + 1;
        let footer_gap = scale_px(8, dpi);
        let footer_h = scale_px(36, dpi);
        let width = grid_w + 2 * pad;
        let height = grid_h + 2 * pad + footer_gap + footer_h;

        let gap = scale_px(24, dpi);
        let edge = scale_px(8, dpi);
        let (min_x, max_x) = if bounds.right - bounds.left >= width + 2 * edge {
            (bounds.left + edge, bounds.right - edge)
        } else {
            (bounds.left, bounds.right)
        };
        let (min_y, max_y) = if bounds.bottom - bounds.top >= height + 2 * edge {
            (bounds.top + edge, bounds.bottom - edge)
        } else {
            (bounds.top, bounds.bottom)
        };

        let x_right = point.x + gap;
        let x_left = point.x - gap - width;
        let y_down = point.y + gap;
        let y_up = point.y - gap - height;
        let xs = if x_right + width <= max_x {
            [x_right, x_left]
        } else {
            [x_left, x_right]
        };
        let ys = if y_down + height <= max_y {
            [y_down, y_up]
        } else {
            [y_up, y_down]
        };

        let make_rect = |l: i32, t: i32| RECT {
            left: l,
            top: t,
            right: l + width,
            bottom: t + height,
        };
        let avoid_padded = avoid.map(|r| {
            let m = scale_px(6, dpi);
            RECT {
                left: r.left - m,
                top: r.top - m,
                right: r.right + m,
                bottom: r.bottom + m,
            }
        });
        let fits = |r: RECT| {
            r.left >= min_x
                && r.right <= max_x
                && r.top >= min_y
                && r.bottom <= max_y
                && !contains(r, point)
        };
        let clear_of_avoid = |r: RECT| avoid_padded.is_none_or(|a| !rects_overlap(r, a));

        let candidates = [
            make_rect(xs[0], ys[0]),
            make_rect(xs[0], ys[1]),
            make_rect(xs[1], ys[0]),
            make_rect(xs[1], ys[1]),
        ];
        let rect = candidates
            .into_iter()
            .find(|&r| fits(r) && clear_of_avoid(r))
            .or_else(|| {
                // In a tight corner where all natural quadrants either clip or
                // overlap the dimension HUD, nudge clear of the HUD if space permits.
                let a = avoid_padded?;
                let nudges = [
                    make_rect(xs[0], a.top - height),
                    make_rect(a.left - width, ys[0]),
                    make_rect(xs[0], a.bottom),
                    make_rect(a.right, ys[0]),
                ];
                nudges
                    .into_iter()
                    .find(|&r| fits(r) && !rects_overlap(r, a))
            })
            .unwrap_or_else(|| {
                let left = xs[0].clamp(min_x, (max_x - width).max(min_x));
                let top = ys[0].clamp(min_y, (max_y - height).max(min_y));
                make_rect(left, top)
            });

        Self {
            point,
            rect,
            dpi,
            step,
            color: None,
            copy_failed_until: None,
        }
    }

    fn is_copy_failed(self) -> bool {
        self.copy_failed_until
            .is_some_and(|until| Instant::now() < until)
    }

    pub(super) fn samples_region(self, rect: RECT) -> bool {
        self.point.x + COLS / 2 >= rect.left
            && self.point.x - COLS / 2 < rect.right
            && self.point.y + ROWS / 2 >= rect.top
            && self.point.y - ROWS / 2 < rect.bottom
    }

    pub(super) fn invalidate(self, hwnd: HWND) {
        // Include the drop shadow on both the old and new panel.
        let mut dirty = self.rect;
        let pad = scale_px(14, self.dpi);
        unsafe {
            let _ = InflateRect(&mut dirty, pad, pad);
            let _ = InvalidateRect(hwnd, Some(&dirty), false);
        }
    }
}

/// Automatically shows the magnifier before selection confirmation (at the
/// pointer) and while resizing borders/corners (anchored to the actual dragged
/// crop edge/corner); hides it while moving the whole selection or after confirmation.
pub(super) fn sync(hwnd: HWND, state: &State, point: POINT) -> Result<()> {
    let anchor = if !state.saving.get()
        && state.ocr.borrow().is_none()
        && state.text_input.borrow().is_none()
    {
        state.selection.get().loupe_anchor(point)
    } else {
        None
    };
    track(hwnd, state, anchor)
}

pub(super) fn hide(hwnd: HWND, state: &State) {
    if let Some(old) = state.loupe.replace(None) {
        old.invalidate(hwnd);
    }
}

fn track(hwnd: HWND, state: &State, point: Option<POINT>) -> Result<()> {
    let point = point.map(|p| POINT {
        x: p.x.clamp(0, state.screen.width - 1),
        y: p.y.clamp(0, state.screen.height - 1),
    });
    let previous = state.loupe.get();
    let avoid = point.and_then(|_| dimensions_avoid_rect(state).ok().flatten());
    let next = if let Some(p) = point {
        let mut loupe = Loupe::new(p, monitor_at(&state.screen, p)?, avoid);
        // Preserve a recent clipboard-error badge across small hand jitter.
        if let Some(until) = previous
            .and_then(|old| old.copy_failed_until)
            .filter(|&until| Instant::now() < until)
        {
            loupe.copy_failed_until = Some(until);
        }
        Some(loupe)
    } else {
        None
    };
    if let (Some(old), Some(new)) = (previous, next) {
        if old.point == new.point
            && old.rect == new.rect
            && old.copy_failed_until.is_some() == new.copy_failed_until.is_some()
        {
            return Ok(());
        }
    } else if previous.is_none() && next.is_none() {
        return Ok(());
    }
    if let Some(old) = state.loupe.replace(next) {
        old.invalidate(hwnd);
    }
    if let Some(loupe) = next {
        loupe.invalidate(hwnd);
    }
    Ok(())
}

/// Copy the center pixel's HEX color (`#RRGGBB`) and immediately dismiss the
/// overlay on success, matching inline OCR's copy-and-exit ergonomics.
/// On clipboard failure, keep the overlay open and highlight the retry badge.
pub(super) fn copy(hwnd: HWND, state: &State, write: impl FnOnce(HWND, &str) -> Result<()>) {
    // A pending paint may still need to composite annotations or redactions.
    // Always copy the exact displayed pixel sample.
    unsafe {
        let _ = UpdateWindow(hwnd);
    }
    let Some(mut loupe) = state.loupe.get() else {
        return;
    };
    // If another topmost window occluded the loupe rect so WM_PAINT skipped
    // painting the panel, fall back to direct sampling—only when annotations
    // are already composited (or absent) so redactions can never be bypassed.
    let color = loupe.color.or_else(|| {
        let doc = state.annotations.borrow();
        let rect = state.selection.get().rect();
        let uncomposited = doc.has_marks()
            && rect.is_some_and(|r| {
                state
                    .annotation_surface
                    .borrow()
                    .as_ref()
                    .is_none_or(|s| s.rect != r || s.revision != doc.revision())
            });
        drop(doc);
        if uncomposited {
            return None;
        }
        samples(state, loupe.point)
            .ok()
            .and_then(|grid| grid[grid.len() / 2])
    });
    let Some(color) = color else { return };
    let owner = if state.clipboard_owner.is_invalid() {
        hwnd
    } else {
        state.clipboard_owner
    };
    if write(owner, &hex(color)).is_ok() {
        unsafe {
            finish(hwnd, state, None);
        }
    } else {
        loupe.color = Some(color);
        loupe.copy_failed_until = Some(Instant::now() + COPY_FAILED_DURATION);
        state.loupe.set(Some(loupe));
        loupe.invalidate(hwnd);
    }
}

fn hex(Rgb { r, g, b }: Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

// Shift each interior gridline slightly away from its pixel's own brightness
// so pixel boundaries stay legible across black, white, and neutral mid-gray.
fn grid_line(c: Rgb) -> Rgb {
    let luma = (54 * u16::from(c.r) + 183 * u16::from(c.g) + 19 * u16::from(c.b)) / 256;
    let target: u16 = if luma >= 128 { 0 } else { 255 };
    let mix = |v: u8| ((u16::from(v) * 6 + target) / 7) as u8;
    Rgb::new(mix(c.r), mix(c.g), mix(c.b))
}

// Read the frozen image without the selection dimmer, borders, toolbar or
// loupe. Inside an annotated selection sample its composited DIB so the
// original pixels underneath a redaction never appear in the magnification.
// Pixels outside all physical monitors (non-rectangular desktop dead corners)
// return None so they render as out-of-bounds instead of solid black.
fn samples(state: &State, center: POINT) -> Result<[Option<Rgb>; (COLS * ROWS) as usize]> {
    let surface = state.annotation_surface.borrow();
    let overlay = if let Some(s) = surface
        .as_ref()
        .filter(|s| Some(s.rect) == state.selection.get().rect())
    {
        let w = s.rect.right - s.rect.left;
        let len = crate::capture::pixel_len(w, s.rect.bottom - s.rect.top)?;
        // The surface owns this DIB. Read only after finishing queued GDI
        // operations and keep the borrow local to this synchronous copy.
        let pixels = unsafe {
            GdiFlush().ok()?;
            std::slice::from_raw_parts(s.bits.as_ptr(), len)
        };
        Some((s.rect, w, pixels))
    } else {
        None
    };
    let monitors = &state.monitors;
    Ok(std::array::from_fn(|i| {
        let p = POINT {
            x: center.x + i as i32 % COLS - COLS / 2,
            y: center.y + i as i32 / COLS - ROWS / 2,
        };
        if !monitors.is_empty() && !monitors.iter().any(|&r| contains(r, p)) {
            return None;
        }
        if let Some((rect, width, pixels)) = overlay {
            if contains(rect, p) {
                return pixel(
                    pixels,
                    width,
                    POINT {
                        x: p.x - rect.left,
                        y: p.y - rect.top,
                    },
                );
            }
        }
        pixel(&state.screen.pixels, state.screen.width, p)
    }))
}

pub(super) fn paint(dc: HDC, state: &State) -> Result<()> {
    let Some(mut loupe) = state.loupe.get() else {
        return Ok(());
    };
    let visible = {
        let mut bounds = loupe.rect;
        let pad = scale_px(14, loupe.dpi);
        bounds.left -= pad;
        bounds.top -= pad;
        bounds.right += pad;
        bounds.bottom += pad;
        unsafe { RectVisible(dc, &bounds).as_bool() }
    };
    if !visible {
        return Ok(());
    }
    let grid = samples(state, loupe.point)?;
    let Some(color) = grid[grid.len() / 2] else {
        return Ok(());
    };
    loupe.color = Some(color);
    if !loupe.is_copy_failed() {
        loupe.copy_failed_until = None;
    }
    state.loupe.set(Some(loupe));
    state.with_loupe_fonts(loupe.dpi, |fonts| unsafe {
        draw(dc, fonts, loupe, &grid, color)
    })
}

unsafe fn draw(
    dc: HDC,
    fonts: &LoupeFonts,
    loupe: Loupe,
    grid: &[Option<Rgb>],
    color: Rgb,
) -> Result<()> {
    let saved = SaveDC(dc);
    if saved == 0 {
        return Err(Error::from_win32());
    }
    let _restore = SavedDc { dc, saved };
    let pal = theme::palette();
    let Loupe {
        rect, dpi, step, ..
    } = loupe;
    let sc = |n: i32| scale_px(n, dpi);

    // 1. Elevated Tokyo Night panel surface.
    theme::draw_panel(
        dc,
        rect,
        sc(10) as f32,
        dpi,
        PanelStyle {
            fill: pal.surface,
            border: Some(pal.border),
            top_highlight: true,
            shadow: true,
        },
    )?;

    // 2. Framed pixel magnification well with luma-adaptive interior gridlines
    //    and a subtle checkerboard for out-of-bounds pixels at screen edges.
    let pad = sc(9);
    let gx = rect.left + pad;
    let gy = rect.top + pad;
    let grid_w = COLS * step + 1;
    let grid_h = ROWS * step + 1;
    let grid_rect = RECT {
        left: gx,
        top: gy,
        right: gx + grid_w,
        bottom: gy + grid_h,
    };
    let ix = gx + 1;
    let iy = gy + 1;
    let inner_right = ix + COLS * step - 1;
    let inner_bottom = iy + ROWS * step - 1;
    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);

    for (i, sample) in grid.iter().enumerate() {
        let col = i as i32 % COLS;
        let row = i as i32 / COLS;
        let left = ix + col * step;
        let top = iy + row * step;
        let slot = RECT {
            left,
            top,
            right: (left + step).min(inner_right),
            bottom: (top + step).min(inner_bottom),
        };
        if let Some(c) = *sample {
            SetDCBrushColor(dc, grid_line(c).colorref());
            FillRect(dc, &slot, brush);
            let fill = RECT {
                left,
                top,
                right: left + step - 1,
                bottom: top + step - 1,
            };
            SetDCBrushColor(dc, c.colorref());
            FillRect(dc, &fill, brush);
        } else {
            // Subtle 2x2 micro-checkerboard marks the edge of physical monitors.
            SetDCBrushColor(dc, pal.surface_recessed.colorref());
            FillRect(dc, &slot, brush);
            let half = (step / 2).max(1);
            SetDCBrushColor(dc, pal.surface.colorref());
            for (qx, qy) in [(0, 0), (half, half)] {
                let quad = RECT {
                    left: (left + qx).min(slot.right),
                    top: (top + qy).min(slot.bottom),
                    right: (left + qx + half).min(slot.right),
                    bottom: (top + qy + half).min(slot.bottom),
                };
                if quad.right > quad.left && quad.bottom > quad.top {
                    FillRect(dc, &quad, brush);
                }
            }
        }
    }

    // Crisp symmetric 1 px border around all four sides of the pixel well.
    SetDCBrushColor(dc, pal.border_strong.colorref());
    FrameRect(dc, &grid_rect, brush);

    // High-contrast double reticle around the center pixel, scaled for HiDPI.
    let mut focus = RECT {
        left: ix + (COLS / 2) * step - 1,
        top: iy + (ROWS / 2) * step - 1,
        right: ix + (COLS / 2 + 1) * step,
        bottom: iy + (ROWS / 2 + 1) * step,
    };
    let ring_thickness = if dpi >= 168 { 2 } else { 1 };
    for value in [0u8, 255u8] {
        SetDCBrushColor(dc, theme::rgb(value, value, value));
        for _ in 0..ring_thickness {
            FrameRect(dc, &focus, brush);
            let _ = InflateRect(&mut focus, -1, -1);
        }
    }

    // 3. Footer: color swatch + tabular HEX/RGB values + tactile [C] Copy / [!] Retry cue.
    let footer_top = grid_rect.bottom + sc(8);
    let footer_bottom = rect.bottom - pad;
    let footer_h = (footer_bottom - footer_top).max(1);
    let swatch_size = sc(30).min(footer_h);
    let swatch_top = footer_top + (footer_h - swatch_size) / 2;
    let swatch = RECT {
        left: gx,
        top: swatch_top,
        right: gx + swatch_size,
        bottom: swatch_top + swatch_size,
    };
    theme::draw_panel(
        dc,
        swatch,
        sc(6) as f32,
        dpi,
        PanelStyle {
            fill: color,
            border: Some(pal.border_strong),
            top_highlight: false,
            shadow: false,
        },
    )?;

    let text_x = swatch.right + sc(6);
    let right = grid_rect.right;
    let row1_h = sc(19);
    let row1_bottom = footer_top + row1_h;
    SetBkMode(dc, TRANSPARENT);

    let hex_str = hex(color);
    let mut hex_units: Vec<u16> = hex_str.encode_utf16().collect();
    SelectObject(dc, fonts.hex);
    let mut hex_ext = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &hex_units, &mut hex_ext);

    let key_h = sc(18).min(row1_h);
    let key_top = footer_top + (row1_h - key_h) / 2;
    let key_w = sc(18);
    let key_gap = sc(3);

    let failed = loupe.is_copy_failed();
    let (badge_label, hint_str, badge_style, badge_ink, hint_ink) = if failed {
        (
            "!",
            crate::i18n::picker_copy_retry(),
            PanelStyle {
                fill: pal.danger_surface,
                border: Some(pal.danger),
                top_highlight: false,
                shadow: false,
            },
            pal.danger_text,
            pal.danger_text,
        )
    } else {
        (
            "C",
            crate::i18n::picker_copy_hint(),
            PanelStyle {
                fill: pal.surface_elevated,
                border: Some(pal.border_strong),
                top_highlight: true,
                shadow: false,
            },
            pal.text_primary,
            pal.text_muted,
        )
    };

    let mut hint_units: Vec<u16> = hint_str.encode_utf16().collect();
    SelectObject(dc, fonts.hint);
    let mut hint_ext = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &hint_units, &mut hint_ext);

    let show_hint = text_x + hex_ext.cx + sc(4) + key_w + key_gap + hint_ext.cx <= right;
    let key_right = if show_hint {
        let hint_rect_left = right - hint_ext.cx;
        let mut hint_rect = RECT {
            left: hint_rect_left,
            top: footer_top,
            right,
            bottom: row1_bottom,
        };
        SetTextColor(dc, hint_ink.colorref());
        DrawTextW(
            dc,
            &mut hint_units,
            &mut hint_rect,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX,
        );
        hint_rect_left - key_gap
    } else {
        right
    };
    let key = RECT {
        left: key_right - key_w,
        top: key_top,
        right: key_right,
        bottom: key_top + key_h,
    };
    theme::draw_panel(dc, key, sc(4) as f32, dpi, badge_style)?;
    SelectObject(dc, fonts.key);
    SetTextColor(dc, badge_ink.colorref());
    let mut key_units: Vec<u16> = badge_label.encode_utf16().collect();
    let mut r = key;
    DrawTextW(
        dc,
        &mut key_units,
        &mut r,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );
    let hex_right = key.left - key_gap;

    SelectObject(dc, fonts.hex);
    SetTextColor(dc, pal.text_primary.colorref());
    let mut hex_rect = RECT {
        left: text_x,
        top: footer_top,
        right: hex_right.max(text_x),
        bottom: row1_bottom,
    };
    DrawTextW(
        dc,
        &mut hex_units,
        &mut hex_rect,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );

    let rgb_str = format!("RGB {}, {}, {}", color.r, color.g, color.b);
    let mut rgb_units: Vec<u16> = rgb_str.encode_utf16().collect();
    SelectObject(dc, fonts.rgb);
    SetTextColor(dc, pal.text_muted.colorref());
    let mut rgb_rect = RECT {
        left: text_x,
        top: row1_bottom + sc(1),
        right,
        bottom: footer_bottom,
    };
    DrawTextW(
        dc,
        &mut rgb_units,
        &mut rgb_rect,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(width: i32, height: i32, bgra: [u8; 4]) -> Result<CapturedScreen> {
        let (bitmap, bits) = Bitmap::new(width, height)?;
        let pixels = bgra.repeat((width * height) as usize);
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.as_ptr(), pixels.len());
        }
        Ok(CapturedScreen {
            x: 0,
            y: 0,
            width,
            height,
            bitmap,
            pixels,
        })
    }

    #[test]
    fn crosshair_adapts_to_obs_dark_panels_and_stays_stable_in_midtones() -> Result<()> {
        let mut bg = screen(64, 64, [48, 42, 38, 255])?;
        let lit = Some(RECT {
            left: 0,
            top: 0,
            right: 64,
            bottom: 64,
        });
        let center = POINT { x: 32, y: 32 };
        assert!(!dark_stroke(&bg, lit, center, true));
        bg.pixels.fill(255);
        assert!(dark_stroke(&bg, lit, center, false));
        assert!(!dark_stroke(&bg, None, center, false));
        bg.pixels.fill(128);
        for previous in [true, false] {
            assert_eq!(dark_stroke(&bg, lit, center, previous), previous);
        }
        Ok(())
    }

    #[test]
    fn grid_lines_maintain_contrast_on_black_white_and_midgray() {
        for v in [0u8, 38, 127, 128, 140, 236, 255] {
            let base = Rgb::new(v, v, v);
            let line = grid_line(base);
            let diff = base.r.abs_diff(line.r);
            assert!(
                diff >= 16,
                "grid line contrast too low on gray {v}: line={} (diff={diff})",
                line.r
            );
        }
    }

    #[test]
    fn both_crosshair_colors_keep_thin_arms_and_clear_hotspots_across_sizes() -> Result<()> {
        for size in [32usize, 48, 64] {
            let center = size / 2 - 1;
            let hole = (size / 32).max(1);
            let arm = size * 12 / 32;
            for dark in [true, false] {
                let cursor = SelectionCursor::for_size(size, dark)?;
                let mut info = ICONINFO::default();
                unsafe {
                    GetIconInfo(HICON(cursor.0 .0), &mut info)?;
                    let _ = DeleteObject(info.hbmMask);
                    if !info.hbmColor.is_invalid() {
                        let _ = DeleteObject(info.hbmColor);
                    }
                }
                assert_eq!(
                    (info.xHotspot, info.yHotspot),
                    (center as u32, center as u32)
                );
                let (bitmap, bits) = Bitmap::new(size as i32, size as i32)?;
                let len = size * size * 4;
                unsafe {
                    bits.as_ptr().write_bytes(88, len);
                }
                let mut dc = MemoryDc::new()?;
                {
                    let dst = dc.select(&bitmap)?;
                    unsafe {
                        DrawIconEx(
                            dst.dc(),
                            0,
                            0,
                            HICON(cursor.0 .0),
                            size as i32,
                            size as i32,
                            0,
                            None,
                            DI_NORMAL,
                        )?;
                        GdiFlush().ok()?;
                    }
                }
                let data = unsafe { std::slice::from_raw_parts(bits.as_ptr(), len) };
                let ink = if dark { 0 } else { 255 };
                for (i, pixel) in data.chunks_exact(4).enumerate() {
                    let dx = (i % size).abs_diff(center);
                    let dy = (i / size).abs_diff(center);
                    let expected = if dx <= hole && dy <= hole {
                        88
                    } else if dx == 0 && (hole + 1..=arm - 1).contains(&dy)
                        || dy == 0 && (hole + 1..=arm - 1).contains(&dx)
                    {
                        ink
                    } else if dx <= 1 && (hole + 1..=arm).contains(&dy)
                        || dy <= 1 && (hole + 1..=arm).contains(&dx)
                    {
                        255 - ink
                    } else {
                        88
                    };
                    assert_eq!(
                        pixel[..3],
                        [expected; 3],
                        "size={size}, pixel {i}, dark={dark}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn panel_flips_at_edges_stays_on_monitor_and_avoids_dimension_hud() {
        let bounds = RECT {
            left: 1440,
            top: 360,
            right: 3360,
            bottom: 1440,
        };
        for dpi in [96, 120, 144, 192, 288] {
            let edge = scale_px(8, dpi);
            for x in [1440, 2400, 3359] {
                for y in [360, 900, 1439] {
                    let p = POINT { x, y };
                    let loupe = Loupe::new(p, MonitorContext { bounds, dpi }, None);
                    let r = loupe.rect;
                    assert!(!contains(r, p));
                    assert!(r.left >= bounds.left + edge && r.right <= bounds.right - edge);
                    assert!(r.top >= bounds.top + edge && r.bottom <= bounds.bottom - edge);
                }
            }
        }
        // Hovering just above a window's top-left HUD flips the loupe clear of the HUD.
        let hud = RECT {
            left: 1840,
            top: 628,
            right: 1936,
            bottom: 653,
        };
        let p = POINT { x: 1820, y: 610 };
        let loupe = Loupe::new(p, MonitorContext { bounds, dpi: 96 }, Some(hud));
        assert!(!contains(loupe.rect, p));
        assert!(!rects_overlap(loupe.rect, hud));

        // Dragging a small selection in the bottom-right corner also avoids the HUD.
        let corner_hud = RECT {
            left: 3220,
            top: 1288,
            right: 3310,
            bottom: 1313,
        };
        let corner_p = POINT { x: 3320, y: 1400 };
        let corner_loupe = Loupe::new(
            corner_p,
            MonitorContext { bounds, dpi: 96 },
            Some(corner_hud),
        );
        assert!(!contains(corner_loupe.rect, corner_p));
        assert!(!rects_overlap(corner_loupe.rect, corner_hud));
    }

    #[test]
    fn non_rectangular_monitor_dead_corners_sample_as_out_of_bounds() -> Result<()> {
        let service = crate::ocr_service::Service::with_plugins(vec![]).unwrap();
        let bg = screen(600, 400, [0, 0, 0, 255])?;
        let mut state = prepare_overlay(bg, service.client(), HWND::default())?;
        // Simulate a 300x250 left monitor beside a 300x400 right monitor:
        // (0..300, 250..400) is an unmapped dead corner.
        state.monitors = vec![
            RECT {
                left: 0,
                top: 0,
                right: 300,
                bottom: 250,
            },
            RECT {
                left: 300,
                top: 0,
                right: 600,
                bottom: 400,
            },
        ];
        // Bottom edge of the shorter left monitor sees None below y = 249.
        let bottom = samples(&state, POINT { x: 150, y: 249 })?;
        assert!(bottom[bottom.len() / 2].is_some());
        assert_eq!(bottom[bottom.len() / 2 + COLS as usize], None);

        // Seam between left and right monitors still samples real pixels across x = 300.
        let seam = samples(&state, POINT { x: 299, y: 120 })?;
        assert!(seam[seam.len() / 2].is_some());
        assert!(seam[seam.len() / 2 + 1].is_some());
        Ok(())
    }

    #[test]
    fn loupe_auto_tracks_preselection_and_resizing_copies_hex_and_masks_redactions() -> Result<()> {
        let service = crate::ocr_service::Service::with_plugins(vec![]).unwrap();
        let mut bg = screen(640, 480, [38, 32, 28, 255])?;
        let point = POINT { x: 120, y: 120 };
        let offset = ((point.y * bg.width + point.x) * 4) as usize;
        bg.pixels[offset..offset + 4].copy_from_slice(&[0x0b, 0x9d, 0xff, 255]);
        let state = prepare_overlay(bg, service.client(), HWND::default())?;
        let window = Window(unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                640,
                480,
                None,
                None,
                None,
                None,
            )?
        });
        let send = |msg, key, param| unsafe {
            handle_message(window.0, msg, WPARAM(key), LPARAM(param), &state)
        };
        let mut dc = MemoryDc::new()?;
        let dst = dc.select(&state.buffer)?;

        // Pre-selection mouse move automatically shows the loupe without any modifier key.
        send(WM_MOUSEMOVE, 0, 120 | (120 << 16))?;
        assert_eq!(state.loupe.get().unwrap().point, point);
        paint(dst.dc(), &state)?;
        let read = || hex(state.loupe.get().unwrap().color.unwrap());
        assert_eq!(read(), "#FF9D0B");

        // Out-of-bounds pixels near (0, 0) report None while center stays valid.
        let edge = samples(&state, POINT { x: 0, y: 0 })?;
        assert_eq!(edge[edge.len() / 2 - 1], None);
        assert_eq!(edge[edge.len() / 2], Some(Rgb::new(28, 32, 38)));

        // Clipboard failure keeps the overlay open, sets the retry badge,
        // and survives a 1 px hand jitter right after the failed copy.
        copy(window.0, &state, |_, _| Err(Error::from_win32()));
        assert!(!state.done.get());
        assert!(state.loupe.get().unwrap().is_copy_failed());
        send(WM_MOUSEMOVE, 0, 121 | (120 << 16))?;
        assert!(state.loupe.get().unwrap().is_copy_failed());

        // Free-dragging a region keeps the loupe visible; releasing hides it.
        send(WM_LBUTTONDOWN, 0, 50 | (50 << 16))?;
        send(WM_MOUSEMOVE, 0, 350 | (350 << 16))?;
        assert!(state.loupe.get().is_some());
        send(WM_LBUTTONUP, 0, 350 | (350 << 16))?;
        assert!(state.loupe.get().is_none());
        assert!(state.selection.get().confirmed_rect().is_some());

        // Moving the whole selection keeps the loupe hidden.
        send(WM_LBUTTONDOWN, 0, 200 | (200 << 16))?;
        assert!(state.loupe.get().is_none());
        send(WM_MOUSEMOVE, 0, 210 | (210 << 16))?;
        assert!(state.loupe.get().is_none());
        send(WM_LBUTTONUP, 0, 210 | (210 << 16))?;
        assert!(state.loupe.get().is_none());

        // Add a redaction covering (120, 120), then grab a resize handle 3 px
        // off-center: the loupe anchors to the real corner and never exposes the original pixel.
        let rect = state.selection.get().confirmed_rect().unwrap();
        {
            let mut doc = state.annotations.borrow_mut();
            doc.tool = Some(Tool::Redact);
            doc.begin(POINT { x: 92, y: 92 }, rect, 96);
            doc.end(POINT { x: 155, y: 155 }, rect);
            doc.tool = None;
        }
        draw_annotations(dst.dc(), &state, rect)?;
        let grab = POINT {
            x: rect.right + 3,
            y: rect.bottom + 3,
        };
        send(
            WM_LBUTTONDOWN,
            0,
            (grab.x as isize) | ((grab.y as isize) << 16),
        )?;
        assert_eq!(
            state.loupe.get().unwrap().point,
            POINT {
                x: rect.right - 1,
                y: rect.bottom - 1,
            }
        );
        let masked_grid = samples(&state, point)?;
        assert_ne!(hex(masked_grid[masked_grid.len() / 2].unwrap()), "#FF9D0B");
        send(
            WM_LBUTTONUP,
            0,
            (grab.x as isize) | ((grab.y as isize) << 16),
        )?;
        assert!(state.loupe.get().is_none());
        assert_eq!(state.selection.get().confirmed_rect(), Some(rect));

        // Pressing C while the loupe is hidden does nothing.
        copy(window.0, &state, |_, _| panic!("copy while hidden"));
        assert!(!state.done.get());

        // Clicking outside to start a new selection brings back the loupe;
        // even if WM_PAINT was occluded (loupe.color == None), C still copies
        // the exact pixel and immediately dismisses the overlay.
        send(WM_LBUTTONDOWN, 0, 10 | (10 << 16))?;
        assert!(state.loupe.get().is_some());
        send(WM_MOUSEMOVE, 0, 120 | (120 << 16))?;
        assert!(state.loupe.get().unwrap().color.is_none());
        let mut copied_value = String::new();
        copy(window.0, &state, |owner, value| {
            assert_eq!(owner, window.0);
            copied_value = value.to_string();
            Ok(())
        });
        assert_eq!(copied_value, "#FF9D0B");
        assert!(state.done.get());
        assert!(state.result.get().is_none());
        Ok(())
    }

    #[test]
    fn loupe_renders_cleanly_across_themes_dpis_and_languages() -> Result<()> {
        let service = crate::ocr_service::Service::with_plugins(vec![]).unwrap();
        let bg = screen(640, 480, [128, 128, 128, 255])?;
        let state = prepare_overlay(bg, service.client(), HWND::default())?;
        let mut dc = MemoryDc::new()?;
        let dst = dc.select(&state.buffer)?;
        for resolved in [theme::ResolvedTheme::Light, theme::ResolvedTheme::Dark] {
            let _theme = theme::ThemeGuard::set(resolved);
            for lang in [
                crate::i18n::Language::En,
                crate::i18n::Language::ZhHans,
                crate::i18n::Language::ZhHant,
                crate::i18n::Language::Ja,
                crate::i18n::Language::Ko,
            ] {
                let _lang = crate::i18n::LanguageGuard::set(lang);
                for dpi in [96, 120, 144, 192] {
                    for copy_failed in [false, true] {
                        let mut loupe = Loupe::new(
                            POINT { x: 100, y: 100 },
                            MonitorContext {
                                bounds: RECT {
                                    left: 0,
                                    top: 0,
                                    right: 640,
                                    bottom: 480,
                                },
                                dpi,
                            },
                            None,
                        );
                        if copy_failed {
                            loupe.copy_failed_until = Some(Instant::now() + COPY_FAILED_DURATION);
                        }
                        state.loupe.set(Some(loupe));
                        paint(dst.dc(), &state)?;
                    }
                }
            }
        }
        Ok(())
    }
}
