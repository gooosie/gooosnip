//! Native modal shortcut editor styled with gooosnip's Obsidian Slate + Electric Cobalt
//! design language, Per-Monitor V2 DPI scaling, and double-buffered SDF rendering.
use crate::{
    app_icon::render_icon_pixels,
    capture::{Bitmap, MemoryDc},
    hotkey::{Hotkey, Shortcut},
    theme::{self, Palette, PanelStyle},
    toolbar::contains,
};
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
};
use windows::{
    core::{w, Error, Result, HSTRING},
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::{
            Dwm::{
                DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
                DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
                DWM_WINDOW_CORNER_PREFERENCE,
            },
            Gdi::*,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::{
                AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow,
                GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI,
            },
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
};

const CLASS_NAME: windows::core::PCWSTR = w!("gooosnip.HotkeySettings");

const BASE_CLIENT_WIDTH: i32 = 420;
const BASE_CLIENT_HEIGHT: i32 = 246;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusTarget {
    Recorder,
    Reset,
    Cancel,
    Save,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ButtonId {
    Reset,
    Cancel,
    Save,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitTarget {
    Recorder,
    Button(ButtonId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusTone {
    Hint,
    Ready,
    Error,
}

struct ViewModel {
    candidate: Option<Shortcut>,
    holding_mods: u32,
    status_tone: StatusTone,
    status_text: String,
    focus: FocusTarget,
    hovered: Option<HitTarget>,
    pressed: Option<ButtonId>,
}

impl ViewModel {
    fn new(current: Shortcut) -> Self {
        Self {
            candidate: Some(current),
            holding_mods: 0,
            status_tone: StatusTone::Hint,
            status_text: crate::i18n::hotkey_hint_default().to_string(),
            focus: FocusTarget::Recorder,
            hovered: None,
            pressed: None,
        }
    }

    fn reset_enabled(&self) -> bool {
        self.candidate != Some(Shortcut::default())
    }

    fn save_enabled(&self) -> bool {
        self.candidate.is_some()
    }

    fn button_enabled(&self, id: ButtonId) -> bool {
        match id {
            ButtonId::Reset => self.reset_enabled(),
            ButtonId::Cancel => true,
            ButtonId::Save => self.save_enabled(),
        }
    }

    fn focus_enabled(&self, target: FocusTarget) -> bool {
        match target {
            FocusTarget::Recorder | FocusTarget::Cancel => true,
            FocusTarget::Reset => self.reset_enabled(),
            FocusTarget::Save => self.save_enabled(),
        }
    }

    fn cycle_focus(&mut self, reverse: bool) {
        const ORDER: [FocusTarget; 4] = [
            FocusTarget::Recorder,
            FocusTarget::Reset,
            FocusTarget::Cancel,
            FocusTarget::Save,
        ];
        let start = ORDER.iter().position(|&t| t == self.focus).unwrap_or(0);
        for step in 1..=ORDER.len() {
            let idx = if reverse {
                (start + ORDER.len() - step) % ORDER.len()
            } else {
                (start + step) % ORDER.len()
            };
            if self.focus_enabled(ORDER[idx]) {
                self.focus = ORDER[idx];
                self.holding_mods = 0;
                return;
            }
        }
    }
}

struct State<'a> {
    hotkey: RefCell<&'a mut Hotkey>,
    persist: RefCell<&'a mut dyn FnMut(Shortcut) -> Result<()>>,
    view: RefCell<ViewModel>,
    dpi: Cell<i32>,
    tracking_mouse: Cell<bool>,
    closed: Cell<bool>,
    error: RefCell<Option<Error>>,
    hand_cursor: HCURSOR,
    arrow_cursor: HCURSOR,
}

struct Layout {
    header_x: i32,
    title_y: i32,
    subtitle_y: i32,
    card: RECT,
    status_y: i32,
    divider_y: i32,
    divider_left: i32,
    divider_right: i32,
    reset: RECT,
    cancel: RECT,
    save: RECT,
}

impl Layout {
    fn new(width: i32, _height: i32, dpi: i32) -> Self {
        let s = |v: i32| scale(v, dpi);
        let pad_x = s(24);
        let card_top = s(70);
        let card_h = s(68);
        let card = RECT {
            left: pad_x,
            top: card_top,
            right: (width - pad_x).max(pad_x + 1),
            bottom: card_top + card_h,
        };
        let status_y = card.bottom + s(12);
        let divider_y = card.bottom + s(40);
        let btn_top = divider_y + s(16);
        let btn_h = s(34);
        let reset_w = s(92);
        let cancel_w = s(80);
        let save_w = s(84);
        let btn_gap = s(10);

        let reset = RECT {
            left: pad_x,
            top: btn_top,
            right: pad_x + reset_w,
            bottom: btn_top + btn_h,
        };
        let save = RECT {
            left: width - pad_x - save_w,
            top: btn_top,
            right: width - pad_x,
            bottom: btn_top + btn_h,
        };
        let cancel = RECT {
            left: save.left - btn_gap - cancel_w,
            top: btn_top,
            right: save.left - btn_gap,
            bottom: btn_top + btn_h,
        };

        Self {
            header_x: pad_x,
            title_y: s(18),
            subtitle_y: s(43),
            card,
            status_y,
            divider_y,
            divider_left: pad_x,
            divider_right: width - pad_x,
            reset,
            cancel,
            save,
        }
    }

    fn button_rect(&self, id: ButtonId) -> RECT {
        match id {
            ButtonId::Reset => self.reset,
            ButtonId::Cancel => self.cancel,
            ButtonId::Save => self.save,
        }
    }

    fn hit_test(&self, pt: POINT) -> Option<HitTarget> {
        if contains(self.card, pt) {
            Some(HitTarget::Recorder)
        } else if contains(self.reset, pt) {
            Some(HitTarget::Button(ButtonId::Reset))
        } else if contains(self.cancel, pt) {
            Some(HitTarget::Button(ButtonId::Cancel))
        } else if contains(self.save, pt) {
            Some(HitTarget::Button(ButtonId::Save))
        } else {
            None
        }
    }
}

#[inline]
fn scale(value: i32, dpi: i32) -> i32 {
    ((value as f32 * dpi.max(96) as f32) / 96.0).round() as i32
}

pub(crate) fn show(owner: HWND, hotkey: &mut Hotkey) -> Result<()> {
    show_with_store(owner, hotkey, &mut Shortcut::save)
}

fn show_with_store(
    owner: HWND,
    hotkey: &mut Hotkey,
    persist: &mut dyn FnMut(Shortcut) -> Result<()>,
) -> Result<()> {
    theme::sync_system_theme();
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let _class = WindowClass::register(instance)?;
    let (monitor_work, dpi) = cursor_monitor_work_and_dpi()?;
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WINDOW_EX_STYLE::default();
    let (win_w, win_h) = window_size_for_client(
        scale(BASE_CLIENT_WIDTH, dpi),
        scale(BASE_CLIENT_HEIGHT, dpi),
        style,
        ex_style,
        dpi,
    )?;
    let x = monitor_work.left + ((monitor_work.right - monitor_work.left - win_w) / 2).max(0);
    let y = monitor_work.top + ((monitor_work.bottom - monitor_work.top - win_h) / 2).max(0);

    let small_icon = WindowIcon::new(unsafe {
        GetSystemMetricsForDpi(SM_CXSMICON, dpi.max(96) as u32).clamp(16, 64)
    })?;
    let big_icon = WindowIcon::new(unsafe {
        GetSystemMetricsForDpi(SM_CXICON, dpi.max(96) as u32).clamp(32, 96)
    })?;

    hotkey.pause()?;
    let result = {
        let state = State {
            view: RefCell::new(ViewModel::new(hotkey.shortcut())),
            hotkey: RefCell::new(hotkey),
            persist: RefCell::new(persist),
            dpi: Cell::new(dpi),
            tracking_mouse: Cell::new(false),
            closed: Cell::new(false),
            error: RefCell::new(None),
            hand_cursor: unsafe { LoadCursorW(None, IDC_HAND)? },
            arrow_cursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        };

        let disable_owner = !owner.is_invalid() && unsafe { IsWindowVisible(owner).as_bool() };
        if disable_owner {
            unsafe {
                let _ = EnableWindow(owner, false);
            }
        }
        struct OwnerGuard(HWND, bool);
        impl Drop for OwnerGuard {
            fn drop(&mut self) {
                if self.1 {
                    unsafe {
                        let _ = EnableWindow(self.0, true);
                    }
                }
            }
        }
        let _owner_guard = OwnerGuard(owner, disable_owner);

        let window_title = HSTRING::from(crate::i18n::hotkey_window_title());
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                CLASS_NAME,
                &window_title,
                style,
                x,
                y,
                win_w,
                win_h,
                owner,
                None,
                instance,
                Some((&state as *const State<'_>).cast()),
            )?
        };
        struct WindowGuard(HWND);
        impl Drop for WindowGuard {
            fn drop(&mut self) {
                unsafe {
                    if IsWindow(self.0).as_bool() {
                        let _ = DestroyWindow(self.0);
                    }
                }
            }
        }
        let _window_guard = WindowGuard(hwnd);

        unsafe {
            apply_window_chrome(hwnd, theme::palette());
            SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(small_icon.0 .0 as isize),
            );
            SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(big_icon.0 .0 as isize),
            );
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = UpdateWindow(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
        }

        let mut msg = MSG::default();
        while !state.closed.get() && unsafe { IsWindow(hwnd).as_bool() } {
            let status = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
            if status == -1 {
                return Err(Error::from_win32());
            }
            if status == 0 {
                unsafe {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if let Some(error) = state.error.into_inner() {
            Err(error)
        } else {
            Ok(())
        }
    };

    // Cancellation restores the previous binding. A race with another program
    // falls back to the same retry behavior used when starting the application.
    let resume = hotkey.resume();
    unsafe {
        let mut pending = MSG::default();
        while PeekMessageW(&mut pending, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE).as_bool() {}
    }
    result.and(resume)
}

unsafe fn apply_window_chrome(hwnd: HWND, pal: &Palette) {
    let dark: i32 = if pal.is_dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        (&dark as *const i32).cast(),
        size_of::<i32>() as u32,
    );
    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
        size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
    );
    let caption: COLORREF = pal.surface.colorref();
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR,
        (&caption as *const COLORREF).cast(),
        size_of::<COLORREF>() as u32,
    );
    let text: COLORREF = pal.text_primary.colorref();
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TEXT_COLOR,
        (&text as *const COLORREF).cast(),
        size_of::<COLORREF>() as u32,
    );
    let border: COLORREF = pal.border_strong.colorref();
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_BORDER_COLOR,
        (&border as *const COLORREF).cast(),
        size_of::<COLORREF>() as u32,
    );
}

fn cursor_monitor_work_and_dpi() -> Result<(RECT, i32)> {
    unsafe {
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info).ok()?;
        let mut x = 0u32;
        let mut y = 0u32;
        let dpi = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok() && x > 0 {
            x as i32
        } else {
            GetDpiForSystem().max(96) as i32
        };
        Ok((info.rcWork, dpi))
    }
}

fn window_size_for_client(
    client_w: i32,
    client_h: i32,
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    dpi: i32,
) -> Result<(i32, i32)> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: client_w,
        bottom: client_h,
    };
    unsafe {
        AdjustWindowRectExForDpi(&mut rect, style, false, ex_style, dpi.max(96) as u32)?;
    }
    Ok((rect.right - rect.left, rect.bottom - rect.top))
}

fn modifiers() -> u32 {
    [
        (VK_CONTROL, MOD_CONTROL.0),
        (VK_MENU, MOD_ALT.0),
        (VK_SHIFT, MOD_SHIFT.0),
        (VK_LWIN, MOD_WIN.0),
        (VK_RWIN, MOD_WIN.0),
    ]
    .into_iter()
    .filter_map(|(key, flag)| (unsafe { GetKeyState(key.0 as i32) } < 0).then_some(flag))
    .fold(0, |a, b| a | b)
}

fn modifier_tokens(mods: u32) -> Vec<String> {
    let mut tokens = Vec::with_capacity(4);
    for (flag, name) in [
        (MOD_CONTROL.0, "Ctrl"),
        (MOD_ALT.0, "Alt"),
        (MOD_SHIFT.0, "Shift"),
    ] {
        if mods & flag != 0 {
            tokens.push(name.to_string());
        }
    }
    tokens
}

unsafe fn layout_for_window(hwnd: HWND, dpi: i32) -> Layout {
    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    let w = (rect.right - rect.left).max(1);
    let h = (rect.bottom - rect.top).max(1);
    Layout::new(w, h, dpi)
}

fn close_window(hwnd: HWND, state: &State<'_>) {
    state.closed.set(true);
    unsafe {
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
        let _ = DestroyWindow(hwnd);
    }
}

fn trigger_button(hwnd: HWND, state: &State<'_>, id: ButtonId) {
    match id {
        ButtonId::Cancel => close_window(hwnd, state),
        ButtonId::Reset => {
            let mut view = state.view.borrow_mut();
            if !view.reset_enabled() {
                return;
            }
            view.candidate = Some(Shortcut::default());
            view.holding_mods = 0;
            view.status_tone = StatusTone::Ready;
            view.status_text = crate::i18n::hotkey_hint_reset().to_string();
            view.focus = FocusTarget::Recorder;
            drop(view);
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        ButtonId::Save => {
            let candidate = state.view.borrow().candidate;
            let Some(shortcut) = candidate else {
                return;
            };
            let result = state
                .hotkey
                .borrow_mut()
                .change(shortcut, |s| (state.persist.borrow_mut())(s));
            match result {
                Ok(()) => close_window(hwnd, state),
                Err(error) => {
                    let mut view = state.view.borrow_mut();
                    view.holding_mods = 0;
                    view.status_tone = StatusTone::Error;
                    view.status_text = error.message();
                    view.focus = FocusTarget::Recorder;
                    drop(view);
                    unsafe {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
        }
    }
}

unsafe fn handle_key(hwnd: HWND, message: u32, wparam: WPARAM, state: &State<'_>) {
    let key = wparam.0 as u32;
    let is_up = matches!(message, WM_KEYUP | WM_SYSKEYUP);
    let focus = state.view.borrow().focus;

    if !is_up && key == VK_ESCAPE.0 as u32 {
        close_window(hwnd, state);
        return;
    }

    if !is_up && key == VK_TAB.0 as u32 {
        let reverse = GetKeyState(VK_SHIFT.0 as i32) < 0;
        state.view.borrow_mut().cycle_focus(reverse);
        let _ = InvalidateRect(hwnd, None, false);
        return;
    }

    if focus != FocusTarget::Recorder {
        if !is_up && (key == VK_RETURN.0 as u32 || key == VK_SPACE.0 as u32) {
            let button = match focus {
                FocusTarget::Reset => ButtonId::Reset,
                FocusTarget::Cancel => ButtonId::Cancel,
                FocusTarget::Save => ButtonId::Save,
                FocusTarget::Recorder => unreachable!(),
            };
            trigger_button(hwnd, state, button);
        }
        return;
    }

    if is_up {
        let remaining = modifiers() & (MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0);
        let mut view = state.view.borrow_mut();
        if view.holding_mods != remaining {
            view.holding_mods = remaining;
            drop(view);
            let _ = InvalidateRect(hwnd, None, false);
        }
        return;
    }

    let mods = modifiers();
    if key == VK_RETURN.0 as u32 && mods == 0 {
        trigger_button(hwnd, state, ButtonId::Save);
        return;
    }

    if matches!(key, 0x10..=0x12 | 0x5b..=0x5c | 0xa0..=0xa5) {
        let visible = mods & (MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0);
        let mut view = state.view.borrow_mut();
        if view.holding_mods != visible {
            view.holding_mods = visible;
            drop(view);
            let _ = InvalidateRect(hwnd, None, false);
        }
        return;
    }

    let mut view = state.view.borrow_mut();
    view.holding_mods = 0;
    match Shortcut::new(mods, key) {
        Ok(shortcut) => {
            view.candidate = Some(shortcut);
            view.status_tone = StatusTone::Ready;
            view.status_text = crate::i18n::hotkey_hint_ready().to_string();
        }
        Err(error) => {
            view.candidate = None;
            view.status_tone = StatusTone::Error;
            view.status_text = error.message();
        }
    }
    drop(view);
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn handle(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    state: &State<'_>,
) -> Result<LRESULT> {
    match message {
        WM_ERASEBKGND => Ok(LRESULT(1)),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let result = (|| -> Result<()> {
                let mut client = RECT::default();
                GetClientRect(hwnd, &mut client)?;
                let w = (client.right - client.left).max(1);
                let h = (client.bottom - client.top).max(1);
                let (bitmap, _bits) = Bitmap::new(w, h)?;
                let mut memory = MemoryDc::new()?;
                let target = memory.select(&bitmap)?;
                let view = state.view.borrow();
                render_frame(target.dc(), w, h, state.dpi.get(), &view, theme::palette())?;
                BitBlt(dc, 0, 0, w, h, target.dc(), 0, 0, SRCCOPY)?;
                Ok(())
            })();
            let _ = EndPaint(hwnd, &paint);
            result?;
            Ok(LRESULT(0))
        }
        WM_SETTINGCHANGE => {
            if theme::sync_system_theme() {
                apply_window_chrome(hwnd, theme::palette());
                let _ = InvalidateRect(hwnd, None, false);
            }
            Ok(LRESULT(0))
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xffff) as i32;
            state.dpi.set(new_dpi.max(96));
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(hwnd, None, false);
            Ok(LRESULT(0))
        }
        WM_MOUSEMOVE => {
            let pt = POINT {
                x: lparam.0 as u16 as i16 as i32,
                y: (lparam.0 >> 16) as u16 as i16 as i32,
            };
            if !state.tracking_mouse.get() {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut track).is_ok() {
                    state.tracking_mouse.set(true);
                }
            }
            let layout = layout_for_window(hwnd, state.dpi.get());
            let hit = layout.hit_test(pt);
            let mut view = state.view.borrow_mut();
            if view.hovered != hit {
                view.hovered = hit;
                drop(view);
                let _ = InvalidateRect(hwnd, None, false);
            }
            Ok(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            state.tracking_mouse.set(false);
            let mut view = state.view.borrow_mut();
            if view.hovered.is_some() {
                view.hovered = None;
                drop(view);
                let _ = InvalidateRect(hwnd, None, false);
            }
            Ok(LRESULT(0))
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xffff) as u32 == HTCLIENT {
                let view = state.view.borrow();
                let use_hand = match view.hovered {
                    Some(HitTarget::Button(id)) => view.button_enabled(id),
                    Some(HitTarget::Recorder) => true,
                    None => false,
                };
                SetCursor(if use_hand {
                    state.hand_cursor
                } else {
                    state.arrow_cursor
                });
                return Ok(LRESULT(1));
            }
            Ok(DefWindowProcW(hwnd, message, wparam, lparam))
        }
        WM_LBUTTONDOWN => {
            let pt = POINT {
                x: lparam.0 as u16 as i16 as i32,
                y: (lparam.0 >> 16) as u16 as i16 as i32,
            };
            let layout = layout_for_window(hwnd, state.dpi.get());
            let hit = layout.hit_test(pt);
            let mut changed = false;
            {
                let mut view = state.view.borrow_mut();
                match hit {
                    Some(HitTarget::Recorder) => {
                        if view.focus != FocusTarget::Recorder {
                            view.focus = FocusTarget::Recorder;
                            changed = true;
                        }
                    }
                    Some(HitTarget::Button(id)) if view.button_enabled(id) => {
                        view.pressed = Some(id);
                        view.focus = match id {
                            ButtonId::Reset => FocusTarget::Reset,
                            ButtonId::Cancel => FocusTarget::Cancel,
                            ButtonId::Save => FocusTarget::Save,
                        };
                        SetCapture(hwnd);
                        changed = true;
                    }
                    _ => {}
                }
            }
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            Ok(LRESULT(0))
        }
        WM_LBUTTONUP => {
            let pressed = state.view.borrow_mut().pressed.take();
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            if let Some(id) = pressed {
                let pt = POINT {
                    x: lparam.0 as u16 as i16 as i32,
                    y: (lparam.0 >> 16) as u16 as i16 as i32,
                };
                let layout = layout_for_window(hwnd, state.dpi.get());
                let _ = InvalidateRect(hwnd, None, false);
                if layout.hit_test(pt) == Some(HitTarget::Button(id)) {
                    trigger_button(hwnd, state, id);
                }
            }
            Ok(LRESULT(0))
        }
        WM_CAPTURECHANGED => {
            let mut view = state.view.borrow_mut();
            if view.pressed.take().is_some() {
                drop(view);
                let _ = InvalidateRect(hwnd, None, false);
            }
            Ok(LRESULT(0))
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            handle_key(hwnd, message, wparam, state);
            Ok(LRESULT(0))
        }
        // Swallow Alt-chord system characters and menu-char probes to prevent the
        // classic Windows error chime while recording Alt+<key> shortcuts.
        WM_CHAR | WM_SYSCHAR => Ok(LRESULT(0)),
        WM_MENUCHAR => Ok(LRESULT((MNC_CLOSE << 16) as isize)),
        WM_KILLFOCUS => {
            let mut view = state.view.borrow_mut();
            if view.holding_mods != 0 {
                view.holding_mods = 0;
                drop(view);
                let _ = InvalidateRect(hwnd, None, false);
            }
            Ok(LRESULT(0))
        }
        WM_CLOSE => {
            close_window(hwnd, state);
            Ok(LRESULT(0))
        }
        WM_DESTROY => {
            state.closed.set(true);
            Ok(LRESULT(0))
        }
        _ => Ok(DefWindowProcW(hwnd, message, wparam, lparam)),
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
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        let dpi = GetDpiForWindow(hwnd);
        if dpi > 0 {
            let state = &*(create.lpCreateParams as *const State<'_>);
            state.dpi.set(dpi as i32);
        }
        return LRESULT(1);
    }
    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State<'_>;
    if pointer.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let state = &*pointer;
    let result = handle(hwnd, message, wparam, lparam, state);
    if message == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }
    match result {
        Ok(value) => value,
        Err(error) => {
            state.error.replace(Some(error));
            close_window(hwnd, state);
            LRESULT(0)
        }
    }
}

struct Font(HFONT);
impl Font {
    fn new(dpi: i32, px: i32, weight: FONT_WEIGHT) -> Result<Self> {
        let height = -scale(px, dpi).max(10);
        let handle = unsafe {
            CreateFontW(
                height,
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
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                w!("Segoe UI"),
            )
        };
        if handle.is_invalid() {
            return Err(Error::from_win32());
        }
        Ok(Self(handle))
    }
}
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

unsafe fn render_frame(
    dc: HDC,
    width: i32,
    height: i32,
    dpi: i32,
    view: &ViewModel,
    pal: &Palette,
) -> Result<()> {
    let layout = Layout::new(width, height, dpi);
    let s = |v: i32| scale(v, dpi);
    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);

    // 1. Unified Tokyo Night / Tokyo Night Day canvas.
    let full = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    SetDCBrushColor(dc, pal.surface.colorref());
    FillRect(dc, &full, brush);

    let title_font = Font::new(dpi, 16, FW_SEMIBOLD)?;
    let body_font = Font::new(dpi, 12, FW_NORMAL)?;
    let keycap_font = Font::new(dpi, 13, FW_SEMIBOLD)?;
    let button_font = Font::new(dpi, 13, FW_MEDIUM)?;

    SetBkMode(dc, TRANSPARENT);
    let old_font = SelectObject(dc, title_font.handle());

    // 2. Header title & subtitle.
    SetTextColor(dc, pal.text_primary.colorref());
    let title = HSTRING::from(crate::i18n::hotkey_heading());
    TextOutW(dc, layout.header_x, layout.title_y, title.as_wide()).ok()?;

    SelectObject(dc, body_font.handle());
    SetTextColor(dc, pal.text_muted.colorref());
    let subtitle = HSTRING::from(crate::i18n::hotkey_subtitle());
    TextOutW(dc, layout.header_x, layout.subtitle_y, subtitle.as_wide()).ok()?;

    // 3. Tactile Keycap Recorder Card.
    let is_error = view.status_tone == StatusTone::Error && view.holding_mods == 0;
    let is_recording_focus = view.focus == FocusTarget::Recorder;
    let card_fill = if is_error {
        pal.danger_surface
    } else if view.holding_mods != 0 {
        pal.accent_surface
    } else {
        pal.surface_recessed
    };
    let card_border = if is_error {
        pal.danger
    } else if is_recording_focus {
        pal.accent
    } else if view.hovered == Some(HitTarget::Recorder) {
        pal.top_highlight
    } else {
        pal.border_strong
    };
    theme::draw_panel_with_palette(
        dc,
        layout.card,
        s(10) as f32,
        dpi,
        PanelStyle {
            fill: card_fill,
            border: Some(card_border),
            top_highlight: false,
            shadow: false,
        },
        pal,
    )?;

    draw_recorder_contents(dc, layout.card, dpi, view, pal, &keycap_font, &body_font)?;

    // 4. Semantic status dot + line.
    let (dot_color, text_color) = match view.status_tone {
        StatusTone::Hint => (pal.text_muted, pal.text_muted),
        StatusTone::Ready => (pal.accent, pal.accent_text),
        StatusTone::Error => (pal.danger, pal.danger_text),
    };
    SelectObject(dc, body_font.handle());
    let mut sample_ext = SIZE::default();
    let sample_ch = [b'A' as u16];
    let _ = GetTextExtentPoint32W(dc, &sample_ch, &mut sample_ext);
    let line_h = sample_ext.cy.max(s(14));
    let dot_size = s(6).max(5);
    let dot_top = layout.status_y + (line_h - dot_size) / 2;
    let dot_rect = RECT {
        left: layout.header_x,
        top: dot_top,
        right: layout.header_x + dot_size,
        bottom: dot_top + dot_size,
    };
    theme::draw_panel_with_palette(
        dc,
        dot_rect,
        dot_size as f32 * 0.5,
        dpi,
        PanelStyle {
            fill: dot_color,
            border: None,
            top_highlight: false,
            shadow: false,
        },
        pal,
    )?;

    SelectObject(dc, body_font.handle());
    SetTextColor(dc, text_color.colorref());
    let mut status_rect = RECT {
        left: dot_rect.right + s(8),
        top: layout.status_y,
        right: width - layout.header_x,
        bottom: layout.divider_y - s(4),
    };
    let mut status_wide: Vec<u16> = view.status_text.encode_utf16().collect();
    DrawTextW(
        dc,
        &mut status_wide,
        &mut status_rect,
        DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX,
    );

    // 5. Hairline inset divider.
    let divider_h = (dpi / 96).max(1);
    let divider_rect = RECT {
        left: layout.divider_left,
        top: layout.divider_y,
        right: layout.divider_right,
        bottom: layout.divider_y + divider_h,
    };
    SetDCBrushColor(dc, pal.divider.colorref());
    FillRect(dc, &divider_rect, brush);

    // 6. Footer action buttons.
    SelectObject(dc, button_font.handle());
    draw_button(
        dc,
        &layout,
        dpi,
        view,
        pal,
        ButtonId::Reset,
        crate::i18n::hotkey_btn_reset(),
    )?;
    draw_button(
        dc,
        &layout,
        dpi,
        view,
        pal,
        ButtonId::Cancel,
        crate::i18n::hotkey_btn_cancel(),
    )?;
    draw_button(
        dc,
        &layout,
        dpi,
        view,
        pal,
        ButtonId::Save,
        crate::i18n::hotkey_btn_save(),
    )?;

    SelectObject(dc, old_font);
    Ok(())
}

unsafe fn draw_recorder_contents(
    dc: HDC,
    card: RECT,
    dpi: i32,
    view: &ViewModel,
    pal: &Palette,
    keycap_font: &Font,
    body_font: &Font,
) -> Result<()> {
    let s = |v: i32| scale(v, dpi);
    let card_w = card.right - card.left;
    let card_h = card.bottom - card.top;

    let (tokens, pending_ellipsis): (Vec<String>, bool) = if view.holding_mods != 0 {
        (modifier_tokens(view.holding_mods), true)
    } else if let Some(shortcut) = view.candidate {
        (shortcut.tokens(), false)
    } else {
        (Vec::new(), false)
    };

    if tokens.is_empty() {
        SelectObject(dc, body_font.handle());
        SetTextColor(
            dc,
            if view.status_tone == StatusTone::Error {
                pal.danger_text.colorref()
            } else {
                pal.text_muted.colorref()
            },
        );
        let mut rect = card;
        let mut label: Vec<u16> = crate::i18n::hotkey_press_prompt().encode_utf16().collect();
        DrawTextW(
            dc,
            &mut label,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        return Ok(());
    }

    SelectObject(dc, keycap_font.handle());
    let cap_h = s(34);
    let min_cap_w = s(36);
    let mut cap_pad = s(13);
    let plus_gap = s(7);
    let plus_w = s(10);

    let mut items: Vec<(String, bool)> = tokens.into_iter().map(|t| (t, false)).collect();
    if pending_ellipsis {
        items.push(("···".to_string(), true));
    }

    let measure_total = |pad: i32| -> (Vec<i32>, i32) {
        let mut widths = Vec::with_capacity(items.len());
        let mut total = 0i32;
        for (idx, (label, _)) in items.iter().enumerate() {
            let wide: Vec<u16> = label.encode_utf16().collect();
            let mut ext = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &wide, &mut ext);
            let w = (ext.cx + pad * 2).max(min_cap_w);
            widths.push(w);
            total += w;
            if idx + 1 < items.len() {
                total += plus_gap * 2 + plus_w;
            }
        }
        (widths, total)
    };

    let max_inner = (card_w - s(24)).max(min_cap_w);
    let (mut widths, mut total_w) = measure_total(cap_pad);
    if total_w > max_inner {
        cap_pad = s(7);
        let measured = measure_total(cap_pad);
        widths = measured.0;
        total_w = measured.1;
    }

    let mut x = card.left + (card_w - total_w) / 2;
    let cap_top = card.top + (card_h - cap_h) / 2;
    let cap_radius = s(7) as f32;
    let item_count = items.len();

    for (idx, ((label, is_ghost), cap_w)) in items.into_iter().zip(widths).enumerate() {
        let cap_rect = RECT {
            left: x,
            top: cap_top,
            right: x + cap_w,
            bottom: cap_top + cap_h,
        };
        let (fill, border, top_highlight, shadow, text_rgb) = if is_ghost {
            (
                pal.ghost_cap_fill,
                Some(pal.border),
                false,
                false,
                pal.text_muted,
            )
        } else if pending_ellipsis {
            (
                pal.accent_tint,
                Some(pal.accent),
                true,
                false,
                pal.accent_text,
            )
        } else {
            (
                pal.surface_elevated,
                Some(pal.border_strong),
                true,
                true,
                pal.text_primary,
            )
        };
        theme::draw_panel_with_palette(
            dc,
            cap_rect,
            cap_radius,
            dpi,
            PanelStyle {
                fill,
                border,
                top_highlight,
                shadow,
            },
            pal,
        )?;
        SelectObject(dc, keycap_font.handle());
        SetTextColor(dc, text_rgb.colorref());
        let mut draw_rect = cap_rect;
        let mut wide: Vec<u16> = label.encode_utf16().collect();
        DrawTextW(
            dc,
            &mut wide,
            &mut draw_rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        x += cap_w;

        if idx + 1 < item_count {
            let plus_rect = RECT {
                left: x + plus_gap,
                top: cap_top,
                right: x + plus_gap + plus_w,
                bottom: cap_top + cap_h,
            };
            SelectObject(dc, body_font.handle());
            SetTextColor(dc, pal.text_muted.colorref());
            let mut plus_wide: Vec<u16> = "+".encode_utf16().collect();
            let mut pr = plus_rect;
            DrawTextW(
                dc,
                &mut plus_wide,
                &mut pr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            x += plus_gap * 2 + plus_w;
        }
    }
    Ok(())
}

unsafe fn draw_button(
    dc: HDC,
    layout: &Layout,
    dpi: i32,
    view: &ViewModel,
    pal: &Palette,
    id: ButtonId,
    label: &str,
) -> Result<()> {
    let primary = id == ButtonId::Save;
    let rect = layout.button_rect(id);
    let enabled = view.button_enabled(id);
    let hovered = enabled && view.hovered == Some(HitTarget::Button(id));
    let pressed = enabled && view.pressed == Some(id);
    let focused = enabled
        && matches!(
            (view.focus, id),
            (FocusTarget::Reset, ButtonId::Reset)
                | (FocusTarget::Cancel, ButtonId::Cancel)
                | (FocusTarget::Save, ButtonId::Save)
        );

    let (fill, border, top_highlight, shadow, text_color) = if primary {
        if !enabled {
            (
                pal.disabled_accent_surface,
                Some(pal.divider),
                false,
                false,
                pal.text_disabled,
            )
        } else if pressed {
            (
                pal.accent_pressed,
                focused.then_some(pal.text_on_accent),
                false,
                false,
                pal.text_on_accent,
            )
        } else if hovered {
            (
                pal.accent_hover,
                focused.then_some(pal.text_on_accent),
                true,
                true,
                pal.text_on_accent,
            )
        } else {
            (
                pal.accent,
                focused.then_some(pal.text_on_accent),
                true,
                true,
                pal.text_on_accent,
            )
        }
    } else if !enabled {
        (
            pal.surface,
            Some(pal.divider),
            false,
            false,
            pal.text_disabled,
        )
    } else if pressed {
        (
            pal.surface_pressed,
            Some(if focused {
                pal.accent
            } else {
                pal.border_strong
            }),
            false,
            false,
            pal.text_primary,
        )
    } else if hovered {
        (
            pal.surface_hover,
            Some(if focused {
                pal.accent
            } else {
                pal.border_strong
            }),
            true,
            false,
            pal.text_primary,
        )
    } else {
        (
            pal.secondary_button,
            Some(if focused { pal.accent } else { pal.border }),
            true,
            false,
            pal.text_primary,
        )
    };

    theme::draw_panel_with_palette(
        dc,
        rect,
        scale(7, dpi) as f32,
        dpi,
        PanelStyle {
            fill,
            border,
            top_highlight,
            shadow,
        },
        pal,
    )?;

    SetTextColor(dc, text_color.colorref());
    let mut draw_rect = rect;
    let mut wide: Vec<u16> = label.encode_utf16().collect();
    DrawTextW(
        dc,
        &mut wide,
        &mut draw_rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    Ok(())
}

impl Font {
    fn handle(&self) -> HGDIOBJ {
        HGDIOBJ(self.0 .0)
    }
}

struct WindowClass(HINSTANCE);
impl WindowClass {
    fn register(instance: HINSTANCE) -> Result<Self> {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            hInstance: instance,
            lpfnWndProc: Some(window_proc),
            lpszClassName: CLASS_NAME,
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

struct WindowIcon(HICON);
impl WindowIcon {
    fn new(side: i32) -> Result<Self> {
        let (bitmap, bits) = Bitmap::new(side, side)?;
        let pixels = render_icon_pixels(side as usize);
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.as_ptr(), pixels.len());
        }
        let mask_stride = (side as usize).div_ceil(16) * 2;
        let mask_bits = vec![0u8; mask_stride * side as usize];
        let mask = Mask(unsafe { CreateBitmap(side, side, 1, 1, Some(mask_bits.as_ptr().cast())) });
        if mask.0.is_invalid() {
            return Err(Error::from_win32());
        }
        Ok(Self(unsafe {
            CreateIconIndirect(&ICONINFO {
                fIcon: true.into(),
                hbmColor: bitmap.handle(),
                hbmMask: mask.0,
                ..Default::default()
            })?
        }))
    }
}
impl Drop for WindowIcon {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

struct Mask(HBITMAP);
impl Drop for Mask {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_keeps_all_controls_non_overlapping_and_inside_bounds_across_dpis() {
        for dpi in [96, 120, 144, 192] {
            let w = scale(BASE_CLIENT_WIDTH, dpi);
            let h = scale(BASE_CLIENT_HEIGHT, dpi);
            let layout = Layout::new(w, h, dpi);
            for rect in [layout.card, layout.reset, layout.cancel, layout.save] {
                assert!(rect.left > 0 && rect.right < w);
                assert!(rect.top > 0 && rect.bottom < h);
            }
            assert!(layout.card.bottom < layout.divider_y);
            assert!(layout.divider_y < layout.reset.top);
            assert!(layout.reset.right < layout.cancel.left);
            assert!(layout.cancel.right < layout.save.left);
        }
    }

    #[test]
    fn focus_cycling_skips_disabled_reset_and_save_buttons() -> Result<()> {
        let mut vm = ViewModel::new(Shortcut::default());
        // Already on Alt+F1 -> Reset is disabled.
        assert!(!vm.reset_enabled());
        assert!(vm.save_enabled());
        vm.cycle_focus(false);
        assert_eq!(vm.focus, FocusTarget::Cancel);
        vm.cycle_focus(false);
        assert_eq!(vm.focus, FocusTarget::Save);
        vm.cycle_focus(false);
        assert_eq!(vm.focus, FocusTarget::Recorder);

        // Invalid chord -> Save is disabled, Reset is enabled.
        vm.candidate = None;
        assert!(vm.reset_enabled());
        assert!(!vm.save_enabled());
        vm.cycle_focus(false);
        assert_eq!(vm.focus, FocusTarget::Reset);
        vm.cycle_focus(false);
        assert_eq!(vm.focus, FocusTarget::Cancel);
        vm.cycle_focus(false);
        assert_eq!(vm.focus, FocusTarget::Recorder);
        Ok(())
    }

    #[test]
    fn offscreen_renderer_handles_all_states_without_error() -> Result<()> {
        for dpi in [96, 144] {
            let w = scale(BASE_CLIENT_WIDTH, dpi);
            let h = scale(BASE_CLIENT_HEIGHT, dpi);
            let (bitmap, _bits) = Bitmap::new(w, h)?;
            let mut memory = MemoryDc::new()?;
            let target = memory.select(&bitmap)?;
            for vm in [
                ViewModel::new(Shortcut::default()),
                ViewModel {
                    candidate: Some(Shortcut::new(MOD_CONTROL.0 | MOD_SHIFT.0, 0x85)?),
                    holding_mods: MOD_CONTROL.0 | MOD_SHIFT.0,
                    status_tone: StatusTone::Ready,
                    status_text: crate::i18n::hotkey_hint_ready().to_string(),
                    focus: FocusTarget::Recorder,
                    hovered: Some(HitTarget::Button(ButtonId::Save)),
                    pressed: None,
                },
                ViewModel {
                    candidate: None,
                    holding_mods: 0,
                    status_tone: StatusTone::Error,
                    status_text: "此快捷键已被其他程序占用，请换一个组合。".to_string(),
                    focus: FocusTarget::Cancel,
                    hovered: Some(HitTarget::Button(ButtonId::Reset)),
                    pressed: Some(ButtonId::Reset),
                },
            ] {
                for resolved in [theme::ResolvedTheme::Light, theme::ResolvedTheme::Dark] {
                    unsafe {
                        render_frame(target.dc(), w, h, dpi, &vm, theme::palette_for(resolved))?;
                    }
                }
            }
        }
        Ok(())
    }
}
