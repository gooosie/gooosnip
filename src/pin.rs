use crate::{
    capture::{pixel_len, top_down_header, Bitmap, CroppedImage, MemoryDc},
    theme::sd_rounded_box,
    toolbar::contains,
};
use std::{cell::Cell, mem::size_of};
use windows::{
    core::{w, Error, Result},
    Win32::{
        Foundation::{
            COLORREF, E_FAIL, E_INVALIDARG, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
            WPARAM,
        },
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::{GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
                TRACKMOUSEEVENT, VK_ESCAPE,
            },
            WindowsAndMessaging::*,
        },
    },
};

const CLASS_NAME: windows::core::PCWSTR = w!("gooosnip.PinnedImage");

/// Windows own no Rust allocations. Each boxed state stays alive until its
/// HWND has received WM_NCDESTROY; closed images are reaped by the app loop.
pub(crate) struct PinBoard {
    windows: Vec<PinnedWindow>,
    owner: HWND,
    _class: WindowClass,
}

impl PinBoard {
    pub(crate) fn new(owner: HWND) -> Result<Self> {
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        Ok(Self {
            windows: Vec::new(),
            owner,
            _class: WindowClass::register(instance)?,
        })
    }

    pub(crate) fn pin(&mut self, image: CroppedImage, origin: POINT) -> Result<()> {
        self.open(image, origin, true)
    }

    fn open(&mut self, image: CroppedImage, origin: POINT, show: bool) -> Result<()> {
        if image.pixels.len() != pixel_len(image.width, image.height)? {
            return Err(Error::new(E_INVALIDARG, "Invalid pinned BGRA buffer"));
        }
        self.reap_closed();
        let monitor = unsafe { MonitorFromPoint(origin, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            GetMonitorInfoW(monitor, &mut info).ok()?;
        }
        let dpi = monitor_dpi(monitor);
        let image_bounds = initial_bounds(image.width, image.height, origin, info.rcWork);
        let layout = Layout::new(
            image_bounds.right - image_bounds.left,
            image_bounds.bottom - image_bounds.top,
            dpi,
        );
        let win_left = image_bounds.left.saturating_sub(layout.pad_left);
        let win_top = image_bounds.top.saturating_sub(layout.pad_top);
        let state = Box::new(State::new(image, layout));
        let title = windows::core::HSTRING::from(crate::i18n::pin_window_title());
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                CLASS_NAME,
                &title,
                WS_POPUP,
                win_left,
                win_top,
                layout.window_width(),
                layout.window_height(),
                self.owner,
                None,
                self._class.0,
                Some((&*state as *const State).cast()),
            )?
        };
        let window = PinnedWindow { state };
        // Populate the per-pixel alpha layered surface before showing so there
        // is never a blank or unshadowed first frame.
        update_layered(hwnd, &window.state)?;
        unsafe {
            if show {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                win_left,
                win_top,
                layout.window_width(),
                layout.window_height(),
                SWP_NOACTIVATE
                    | if show {
                        SWP_SHOWWINDOW
                    } else {
                        SET_WINDOW_POS_FLAGS::default()
                    },
            )?;
        }
        self.windows.push(window);
        Ok(())
    }

    pub(crate) fn reap_closed(&mut self) {
        self.windows
            .retain(|window| !window.state.hwnd.get().is_invalid());
    }

    pub(crate) fn refresh_theme(&mut self) {
        self.reap_closed();
        for window in &self.windows {
            let hwnd = window.state.hwnd.get();
            if !hwnd.is_invalid() {
                let _ = update_layered(hwnd, &window.state);
            }
        }
    }
}

fn monitor_dpi(monitor: HMONITOR) -> u32 {
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    let result = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    if result.is_ok() && dpi_x >= 96 {
        dpi_x
    } else {
        unsafe { GetDpiForSystem() }.max(96)
    }
}

struct PinnedWindow {
    state: Box<State>,
}
impl Drop for PinnedWindow {
    fn drop(&mut self) {
        let hwnd = self.state.hwnd.get();
        if !hwnd.is_invalid() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    cursor: POINT,
    origin: POINT,
}

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    view_width: i32,
    view_height: i32,
    pad_left: i32,
    pad_top: i32,
    pad_right: i32,
    pad_bottom: i32,
    dpi: u32,
}

impl Layout {
    pub(crate) fn new(view_width: i32, view_height: i32, dpi: u32) -> Self {
        let dpi = dpi.clamp(96, 768);
        let scale = dpi as f32 / 96.0;
        // Generous transparent canvas margins so the soft Gaussian shadow
        // decays cleanly to alpha == 0 before reaching any window edge.
        let pad_side = (22.0 * scale).round() as i32;
        let pad_top = (18.0 * scale).round() as i32;
        let pad_bottom = (26.0 * scale).round() as i32;
        Self {
            view_width: view_width.max(1),
            view_height: view_height.max(1),
            pad_left: pad_side,
            pad_top,
            pad_right: pad_side,
            pad_bottom,
            dpi,
        }
    }

    pub(crate) fn window_width(self) -> i32 {
        self.view_width + self.pad_left + self.pad_right
    }

    pub(crate) fn window_height(self) -> i32 {
        self.view_height + self.pad_top + self.pad_bottom
    }

    fn image_rect(self) -> RECT {
        RECT {
            left: self.pad_left,
            top: self.pad_top,
            right: self.pad_left + self.view_width,
            bottom: self.pad_top + self.view_height,
        }
    }
}

struct State {
    hwnd: Cell<HWND>,
    image: CroppedImage,
    layout: Layout,
    active: Cell<bool>,
    hovered: Cell<bool>,
    close_hot: Cell<bool>,
    close_pressed: Cell<bool>,
    drag: Cell<Option<Drag>>,
}

impl State {
    fn new(image: CroppedImage, layout: Layout) -> Self {
        Self {
            hwnd: Cell::new(HWND::default()),
            image,
            layout,
            active: Cell::new(false),
            hovered: Cell::new(false),
            close_hot: Cell::new(false),
            close_pressed: Cell::new(false),
            drag: Cell::new(None),
        }
    }
}

fn initial_bounds(width: i32, height: i32, origin: POINT, work: RECT) -> RECT {
    let margin = 8;
    let available_width = (work.right - work.left - margin * 2).max(1);
    let available_height = (work.bottom - work.top - margin * 2).max(1);
    let (view_width, view_height) = if width <= available_width && height <= available_height {
        (width, height)
    } else if i64::from(width) * i64::from(available_height)
        > i64::from(height) * i64::from(available_width)
    {
        (
            available_width,
            (i64::from(height) * i64::from(available_width) / i64::from(width)).max(1) as i32,
        )
    } else {
        (
            (i64::from(width) * i64::from(available_height) / i64::from(height)).max(1) as i32,
            available_height,
        )
    };
    let width = view_width;
    let height = view_height;
    let left_min = work.left + margin;
    let top_min = work.top + margin;
    let left = origin
        .x
        .clamp(left_min, (work.right - margin - width).max(left_min));
    let top = origin
        .y
        .clamp(top_min, (work.bottom - margin - height).max(top_min));
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        if create.lpCreateParams.is_null() {
            return LRESULT(0);
        }
        let state = &*(create.lpCreateParams as *const State);
        state.hwnd.set(hwnd);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        return LRESULT(1);
    }
    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
    if pointer.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let state = &*pointer;
    if message == WM_NCDESTROY {
        // Clear the handle before its numeric value can be reused for another
        // window. The manager must never destroy a later, unrelated HWND.
        state.hwnd.set(HWND::default());
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    match handle_message(hwnd, message, wparam, lparam, state) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("gooosnip: pinned image error: {error}");
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
    }
}

unsafe fn handle_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    state: &State,
) -> Result<LRESULT> {
    match message {
        WM_ERASEBKGND => return Ok(LRESULT(1)),
        WM_NCHITTEST => {
            let mut point = POINT {
                x: lparam.0 as u16 as i16 as i32,
                y: (lparam.0 >> 16) as u16 as i16 as i32,
            };
            if ScreenToClient(hwnd, &mut point).as_bool()
                && contains(state.layout.image_rect(), point)
            {
                return Ok(LRESULT(HTCLIENT as isize));
            }
            return Ok(LRESULT(HTTRANSPARENT as isize));
        }
        WM_MOUSEMOVE => {
            let mut needs_redraw = false;
            if !state.hovered.replace(true) {
                TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    ..Default::default()
                })?;
                needs_redraw = true;
            }
            let cursor = cursor_position()?;
            if let Some(drag) = state.drag.get() {
                SetWindowPos(
                    hwnd,
                    None,
                    drag.origin
                        .x
                        .saturating_add(cursor.x.saturating_sub(drag.cursor.x)),
                    drag.origin
                        .y
                        .saturating_add(cursor.y.saturating_sub(drag.cursor.y)),
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )?;
            }
            let hot = close_hit(hwnd, cursor, state)?;
            if state.close_hot.replace(hot) != hot {
                needs_redraw = true;
            }
            if needs_redraw {
                update_layered(hwnd, state)?;
            }
            set_cursor(state)?;
        }
        WM_MOUSELEAVE => {
            state.hovered.set(false);
            state.close_hot.set(false);
            update_layered(hwnd, state)?;
        }
        WM_SETCURSOR => {
            set_cursor(state)?;
            return Ok(LRESULT(1));
        }
        WM_LBUTTONDOWN => {
            let _ = SetFocus(hwnd);
            let cursor = cursor_position()?;
            if state.hovered.get() && close_hit(hwnd, cursor, state)? {
                state.close_pressed.set(true);
            } else {
                let mut bounds = RECT::default();
                GetWindowRect(hwnd, &mut bounds)?;
                state.drag.set(Some(Drag {
                    cursor,
                    origin: POINT {
                        x: bounds.left,
                        y: bounds.top,
                    },
                }));
            }
            SetCapture(hwnd);
            update_layered(hwnd, state)?;
        }
        WM_LBUTTONUP => {
            let close = state.close_pressed.get() && close_hit(hwnd, cursor_position()?, state)?;
            end_pointer(hwnd, state);
            if close {
                DestroyWindow(hwnd)?;
            } else {
                update_layered(hwnd, state)?;
            }
        }
        WM_LBUTTONDBLCLK | WM_CLOSE => {
            end_pointer(hwnd, state);
            DestroyWindow(hwnd)?;
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
            end_pointer(hwnd, state);
            DestroyWindow(hwnd)?;
        }
        WM_CAPTURECHANGED => {
            state.drag.set(None);
            state.close_pressed.set(false);
        }
        WM_KILLFOCUS | WM_CANCELMODE => end_pointer(hwnd, state),
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xffff) != WA_INACTIVE as usize;
            if state.active.replace(active) != active {
                update_layered(hwnd, state)?;
            }
            return Ok(DefWindowProcW(hwnd, message, wparam, lparam));
        }
        // Preserve physical image pixels when moving between monitors. Only
        // the hover close button follows the window's current DPI.
        WM_DPICHANGED | WM_SIZE | WM_SETTINGCHANGE => {
            if message == WM_SETTINGCHANGE {
                crate::theme::sync_system_theme();
            }
            update_layered(hwnd, state)?;
        }
        _ => return Ok(DefWindowProcW(hwnd, message, wparam, lparam)),
    }
    Ok(LRESULT(0))
}

unsafe fn end_pointer(hwnd: HWND, state: &State) {
    state.drag.set(None);
    state.close_pressed.set(false);
    if GetCapture() == hwnd {
        let _ = ReleaseCapture();
    }
}

fn cursor_position() -> Result<POINT> {
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point)?;
    }
    Ok(point)
}

fn close_rect(image_rect: RECT, dpi: u32) -> Option<RECT> {
    let width = image_rect.right - image_rect.left;
    let height = image_rect.bottom - image_rect.top;
    if width < 22 || height < 22 {
        return None;
    }
    let dpi = dpi.max(96);
    let margin = (6 * dpi / 96) as i32;
    let margin = margin.min((width - 12) / 2).min((height - 12) / 2).max(3);
    let side = (24 * dpi / 96) as i32;
    let side = side.min(width - margin * 2).min(height - margin * 2);
    Some(RECT {
        left: image_rect.right - side - margin,
        top: image_rect.top + margin,
        right: image_rect.right - margin,
        bottom: image_rect.top + side + margin,
    })
}

unsafe fn close_hit(hwnd: HWND, mut point: POINT, state: &State) -> Result<bool> {
    ScreenToClient(hwnd, &mut point).ok()?;
    let dpi = GetDpiForWindow(hwnd).max(96);
    Ok(close_rect(state.layout.image_rect(), dpi).is_some_and(|rect| contains(rect, point)))
}

unsafe fn set_cursor(state: &State) -> Result<()> {
    let cursor = if state.hovered.get() && state.close_hot.get() {
        IDC_HAND
    } else {
        IDC_SIZEALL
    };
    SetCursor(LoadCursorW(None, cursor)?);
    Ok(())
}

fn update_layered(hwnd: HWND, state: &State) -> Result<()> {
    let win_w = state.layout.window_width();
    let win_h = state.layout.window_height();
    let (bitmap, bits) = Bitmap::new(win_w, win_h)?;
    let mut memory = MemoryDc::new()?;
    let frame = memory.select(&bitmap)?;
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    render_layered_surface(frame.dc(), bits.as_ptr(), dpi, state)?;
    let size = SIZE {
        cx: win_w,
        cy: win_h,
    };
    let origin = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        UpdateLayeredWindow(
            hwnd,
            None,
            None,
            Some(&size),
            frame.dc(),
            Some(&origin),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
    }
}

/// Render the complete premultiplied BGRA8 layered surface:
/// 1. Dual-layer soft diffused shadow (tight contact + wide ambient) in the
///    transparent outer margin around the image, decaying smoothly to alpha = 0.
/// 2. Crisp 1:1 opaque pinned image pixels with zero border or corner cropping.
/// 3. Hover close button inside the image's top-right corner, with opaque alpha
///    explicitly restored after GDI calls.
fn render_layered_surface(dc: HDC, bits: *mut u8, dpi: u32, state: &State) -> Result<()> {
    let layout = state.layout;
    let win_w = layout.window_width();
    let win_h = layout.window_height();
    let img = layout.image_rect();
    let pixels =
        unsafe { std::slice::from_raw_parts_mut(bits, (win_w as usize) * (win_h as usize) * 4) };

    // 1. Soft Snipaste-style dual-layer drop shadow in the outer transparent ring.
    render_soft_shadow(pixels, layout, state.active.get());

    // 2. Draw the pinned image strictly inside `img`.
    let info = BITMAPINFO {
        bmiHeader: top_down_header(state.image.width, state.image.height)?,
        ..Default::default()
    };
    unsafe {
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, None).ok()?;
        let rows = StretchDIBits(
            dc,
            img.left,
            img.top,
            layout.view_width,
            layout.view_height,
            0,
            0,
            state.image.width,
            state.image.height,
            Some(state.image.pixels.as_ptr().cast()),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
        if rows == 0 || rows == -1 {
            return Err(Error::new(E_FAIL, "Could not draw pinned image"));
        }
        if state.hovered.get() {
            if let Some(rect) = close_rect(img, dpi) {
                crate::overlay::draw_close_button(
                    dc,
                    rect,
                    dpi,
                    state.close_hot.get(),
                    state.close_pressed.get(),
                )?;
            }
        }
        GdiFlush().ok()?;
    }

    // 3. GDI calls do not preserve byte 3 (alpha) in 32bpp DIBs. Restore full
    //    opacity inside the image rectangle so UpdateLayeredWindow renders the
    //    image and hover button 100% solid.
    let stride = win_w as usize * 4;
    for y in img.top..img.bottom {
        let row = &mut pixels[y as usize * stride..];
        for x in img.left..img.right {
            row[x as usize * 4 + 3] = 255;
        }
    }
    Ok(())
}

/// Fill the transparent margin outside `layout.image_rect()` with a soft,
/// natural dual-layer premultiplied shadow (subtle near-edge contact shadow
/// plus a wide, airy ambient penumbra).
fn render_soft_shadow(pixels: &mut [u8], layout: Layout, active: bool) {
    let win_w = layout.window_width();
    let win_h = layout.window_height();
    let img = layout.image_rect();
    let scale = layout.dpi as f32 / 96.0;

    let half_w = layout.view_width as f32 * 0.5;
    let half_h = layout.view_height as f32 * 0.5;
    let cx = img.left as f32 + half_w;
    let cy = img.top as f32 + half_h;

    // Gentle overhead light: ambient shadow shifts slightly downward while
    // contact shadow hugs all four edges symmetrically so bright-on-bright pins
    // stay gently separated without a hard border.
    let ambient_y = 4.0 * scale;
    let ambient_blur = 12.5 * scale;
    let contact_y = 1.0 * scale;
    let contact_blur = 2.6 * scale;
    let (ambient_peak, contact_peak) = if active {
        (0.24_f32, 0.14_f32)
    } else {
        (0.16_f32, 0.10_f32)
    };
    // Subtle corner rounding on the shadow penumbra itself softens the harsh
    // 90-degree shadow corners while keeping the image itself crisp and square.
    let shadow_r = (3.5 * scale).min(half_w).min(half_h);

    // Cool obsidian-charcoal tint matching the rest of gooosnip's UI palette.
    const TINT_R: f32 = 10.0;
    const TINT_G: f32 = 15.0;
    const TINT_B: f32 = 24.0;

    let stride = win_w as usize * 4;
    for y in 0..win_h {
        let py = y as f32 + 0.5 - cy;
        let in_y = y >= img.top && y < img.bottom;
        let row = &mut pixels[y as usize * stride..y as usize * stride + stride];
        for x in 0..win_w {
            if in_y && x >= img.left && x < img.right {
                continue;
            }
            let px = x as f32 + 0.5 - cx;
            let d_amb = sd_rounded_box(px, py - ambient_y, half_w, half_h, shadow_r).max(0.0);
            let d_con = sd_rounded_box(px, py - contact_y, half_w, half_h, shadow_r * 0.5).max(0.0);

            let t_amb = d_amb / ambient_blur;
            let t_con = d_con / contact_blur;
            let a_amb = ambient_peak * (-t_amb * t_amb * 1.95).exp();
            let a_con = contact_peak * (-t_con * t_con * 2.2).exp();
            // Porter-Duff screen-like combination of two shadow layers.
            let alpha_f = (1.0 - (1.0 - a_amb) * (1.0 - a_con)).clamp(0.0, 1.0);

            let a = (alpha_f * 255.0).round() as u8;
            let off = x as usize * 4;
            if a == 0 {
                row[off..off + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else {
                let af = a as f32 / 255.0;
                row[off] = (TINT_B * af).round().min(a as f32) as u8;
                row[off + 1] = (TINT_G * af).round().min(a as f32) as u8;
                row[off + 2] = (TINT_R * af).round().min(a as f32) as u8;
                row[off + 3] = a;
            }
        }
    }
}

struct WindowClass(HINSTANCE);
impl WindowClass {
    fn register(instance: HINSTANCE) -> Result<Self> {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            hInstance: instance,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            lpszClassName: CLASS_NAME,
            hCursor: unsafe { LoadCursorW(None, IDC_SIZEALL)? },
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&class) } == 0 {
            return Err(Error::from_win32());
        }
        Ok(Self(instance))
    }
}
impl Drop for WindowClass {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterClassW(CLASS_NAME, self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Window;

    fn image() -> CroppedImage {
        CroppedImage {
            width: 2,
            height: 2,
            pixels: vec![
                0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
            ],
        }
    }

    #[test]
    fn initial_placement_preserves_one_to_one_pixels_and_negative_coordinates() {
        let origin = POINT { x: -1850, y: -100 };
        let rect = initial_bounds(
            400,
            200,
            origin,
            RECT {
                left: -1920,
                top: -200,
                right: 0,
                bottom: 880,
            },
        );
        assert_eq!((rect.left, rect.top), (origin.x, origin.y));
        assert_eq!((rect.right - rect.left, rect.bottom - rect.top), (400, 200));
    }

    #[test]
    fn oversized_image_fits_work_area_without_changing_aspect_ratio() {
        let rect = initial_bounds(
            4000,
            2000,
            POINT { x: 1900, y: 1000 },
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
        );
        assert!(rect.left >= 8 && rect.top >= 8 && rect.right <= 1912 && rect.bottom <= 1072);
        assert_eq!(rect.right - rect.left, (rect.bottom - rect.top) * 2);
    }

    #[test]
    fn native_render_preserves_original_channels_rows_and_soft_shadow_alpha() -> Result<()> {
        let img = image();
        let layout = Layout::new(img.width, img.height, 96);
        let state = State::new(img, layout);
        state.active.set(true);
        let win_w = layout.window_width();
        let win_h = layout.window_height();
        let (bitmap, bits) = Bitmap::new(win_w, win_h)?;
        let mut memory = MemoryDc::new()?;
        {
            let target = memory.select(&bitmap)?;
            render_layered_surface(target.dc(), bits.as_ptr(), 96, &state)?;
        }
        let pixels = unsafe {
            std::slice::from_raw_parts(bits.as_ptr(), (win_w as usize) * (win_h as usize) * 4)
        };
        // Every image pixel is preserved 1:1 with opaque alpha = 255.
        for y in 0..2 {
            for x in 0..2 {
                let dst = ((layout.pad_top + y) * win_w + (layout.pad_left + x)) as usize * 4;
                let src = (y * 2 + x) as usize * 4;
                assert_eq!(&pixels[dst..dst + 3], &state.image.pixels[src..src + 3]);
                assert_eq!(pixels[dst + 3], 255);
            }
        }
        // Outer corners fade cleanly to zero alpha (no hard clipping box).
        assert_eq!(pixels[3], 0);
        // Immediate edge outside the image carries a soft translucent shadow.
        let below = ((layout.pad_top + 2) * win_w + layout.pad_left) as usize * 4;
        assert!(pixels[below + 3] > 20 && pixels[below + 3] < 130);
        // Every pixel obeys premultiplied alpha invariants for UpdateLayeredWindow.
        assert!(pixels
            .chunks_exact(4)
            .all(|pixel| pixel[..3].iter().all(|value| *value <= pixel[3])));
        Ok(())
    }

    #[test]
    fn pin_windows_are_topmost_layered_independent_and_close_with_their_owner() -> Result<()> {
        let owner = Window(unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("pin test owner"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )?
        });
        let mut pins = PinBoard::new(owner.0)?;
        pins.open(image(), POINT { x: 50, y: 50 }, false)?;
        pins.open(image(), POINT { x: 80, y: 80 }, false)?;
        let first = pins.windows[0].state.hwnd.get();
        let second = pins.windows[1].state.hwnd.get();
        unsafe {
            let ex_style = GetWindowLongPtrW(first, GWL_EXSTYLE);
            assert_ne!(ex_style & WS_EX_TOPMOST.0 as isize, 0);
            assert_ne!(ex_style & WS_EX_LAYERED.0 as isize, 0);
            SendMessageW(second, WM_KILLFOCUS, WPARAM(0), LPARAM(0));
            SendMessageW(second, WM_ACTIVATE, WPARAM(WA_INACTIVE as usize), LPARAM(0));
            assert!(IsWindow(second).as_bool());
            assert_ne!(
                GetWindowLongPtrW(second, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize,
                0
            );
            SendMessageW(first, WM_CLOSE, WPARAM(0), LPARAM(0));
            assert!(IsWindow(second).as_bool());
            assert!(IsWindow(owner.0).as_bool());
        }
        pins.reap_closed();
        assert_eq!(pins.windows.len(), 1);
        unsafe {
            DestroyWindow(owner.0)?;
        }
        assert!(pins.windows[0].state.hwnd.get().is_invalid());
        pins.reap_closed();
        assert!(pins.windows.is_empty());
        Ok(())
    }

    #[test]
    #[ignore = "Requires Explorer; briefly adds a tray icon. Exit gooosnip first."]
    fn tray_exit_closes_all_pinned_images() -> Result<()> {
        let tray = crate::tray::Tray::new(crate::hotkey::Shortcut::default(), true)?;
        let mut pins = PinBoard::new(tray.hwnd())?;
        pins.open(image(), POINT { x: 50, y: 50 }, false)?;
        pins.open(image(), POINT { x: 80, y: 80 }, false)?;
        unsafe {
            SendMessageW(tray.hwnd(), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        assert!(pins
            .windows
            .iter()
            .all(|window| window.state.hwnd.get().is_invalid()));
        pins.reap_closed();
        assert!(pins.windows.is_empty());
        let mut message = MSG::default();
        assert!(unsafe { PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE) }.as_bool());
        Ok(())
    }
}
