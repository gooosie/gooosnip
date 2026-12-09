use crate::{
    app_icon::render_icon_pixels, capture::Bitmap, hotkey::Shortcut, startup, theme, Window,
};
use std::{cell::Cell, mem::size_of};
use windows::{
    core::{w, Error, Result, GUID, HSTRING},
    Win32::{
        Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi},
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
};

const CLASS_NAME: windows::core::PCWSTR = w!("gooosnip.TrayOwner");
const TRAY_MESSAGE: u32 = WM_APP + 1;
const RESTORE_TIMER: usize = 1;
const ICON_ID: u32 = 1;
const ICON_GUID: GUID = GUID::from_u128(0x6c31770f_79f6_4d28_a310_8f57507852d4);
const CMD_STARTUP: u32 = 1;
const CMD_EXIT: u32 = 2;
const CMD_HOTKEY: u32 = 3;

pub(crate) struct Tray {
    window: Window,
    state: Box<State>,
    _class: WindowClass,
}

struct State {
    icon: Icon,
    taskbar_created: u32,
    added: Cell<bool>,
    ready: Cell<bool>,
    hotkey_available: Cell<bool>,
    shortcut: Cell<Shortcut>,
    hotkey_settings_requested: Cell<bool>,
    snip_requested: Cell<bool>,
    theme_changed: Cell<bool>,
}

impl Tray {
    pub(crate) fn new(shortcut: Shortcut, hotkey_available: bool) -> Result<Self> {
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        let class = WindowClass::register(instance)?;
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if taskbar_created == 0 {
            return Err(Error::from_win32());
        }
        let state = Box::new(State {
            icon: Icon::new()?,
            taskbar_created,
            added: Cell::new(false),
            ready: Cell::new(false),
            hotkey_available: Cell::new(hotkey_available),
            shortcut: Cell::new(shortcut),
            hotkey_settings_requested: Cell::new(false),
            snip_requested: Cell::new(false),
            theme_changed: Cell::new(false),
        });
        // A hidden top-level window receives Explorer's TaskbarCreated broadcast
        // and also supplies the non-NULL clipboard owner required by CF_DIB.
        let window = Window(unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                CLASS_NAME,
                w!("gooosnip tray owner"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                instance,
                Some((&*state as *const State).cast()),
            )?
        });
        if state.add(window.0).is_err() {
            eprintln!("gooosnip: notification area unavailable; retrying");
            schedule_restore(window.0)?;
        }
        state.ready.set(true);
        Ok(Self {
            window,
            state,
            _class: class,
        })
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.window.0
    }

    pub(crate) fn set_hotkey(&self, shortcut: Shortcut, available: bool) -> Result<()> {
        self.state.shortcut.set(shortcut);
        self.state.hotkey_available.set(available);
        if self.state.added.get() {
            let data = self.state.data(self.window.0);
            if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
                self.state.added.set(false);
                schedule_restore(self.window.0)?;
            }
        }
        Ok(())
    }

    pub(crate) fn take_hotkey_settings_request(&self) -> bool {
        self.state.hotkey_settings_requested.replace(false)
    }

    pub(crate) fn take_snip_request(&self) -> bool {
        self.state.snip_requested.replace(false)
    }

    pub(crate) fn take_theme_changed(&self) -> bool {
        self.state.theme_changed.replace(false)
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.state.remove(self.window.0);
    }
}

impl State {
    fn data(&self, hwnd: HWND) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uCallbackMessage: TRAY_MESSAGE,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP | NIF_GUID,
            hIcon: self.icon.0,
            guidItem: ICON_GUID,
            ..Default::default()
        };
        let tip = if self.hotkey_available.get() {
            crate::i18n::tray_tip_ready(self.shortcut.get())
        } else {
            crate::i18n::tray_tip_occupied(self.shortcut.get())
        };
        let mut tooltip = [0u16; 128];
        for (target, value) in tooltip.iter_mut().zip(tip.encode_utf16()) {
            *target = value;
        }
        data.szTip = tooltip;
        data
    }

    fn add(&self, hwnd: HWND) -> Result<()> {
        if self.added.get() {
            return Ok(());
        }
        let mut data = self.data(hwnd);
        if !unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
            return Err(Error::new(E_FAIL, "Could not add notification icon"));
        }
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if !unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) }.as_bool() {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
            return Err(Error::new(
                E_FAIL,
                "Could not set notification icon version",
            ));
        }
        self.added.set(true);
        eprintln!("gooosnip: tray icon registered");
        Ok(())
    }

    fn remove(&self, hwnd: HWND) {
        if self.added.replace(false) {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.data(hwnd));
            }
        }
    }
}

fn schedule_restore(hwnd: HWND) -> Result<()> {
    if unsafe { SetTimer(hwnd, RESTORE_TIMER, 1000, None) } == 0 {
        return Err(Error::from_win32());
    }
    Ok(())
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
        return LRESULT(1);
    }
    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
    if pointer.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let state = &*pointer;
    if message == state.taskbar_created {
        state.added.set(false);
        if state.add(hwnd).is_err() {
            let _ = schedule_restore(hwnd);
        }
        return LRESULT(0);
    }
    match message {
        TRAY_MESSAGE => {
            let event = lparam.0 as u32 & 0xffff;
            if event == NIN_SELECT || event == (NIN_SELECT | NINF_KEY) {
                state.snip_requested.set(true);
            } else if event == WM_CONTEXTMENU {
                let mut point = POINT {
                    x: wparam.0 as u16 as i16 as i32,
                    y: (wparam.0 >> 16) as u16 as i16 as i32,
                };
                if point.x == -1 && point.y == -1 {
                    let _ = GetCursorPos(&mut point);
                }
                if let Err(error) = show_menu(hwnd, point, state) {
                    crate::report_error(&error);
                }
                if IsWindow(hwnd).as_bool() {
                    let _ = Shell_NotifyIconW(NIM_SETFOCUS, &state.data(hwnd));
                }
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if crate::i18n::sync_system_language() && state.added.get() {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &state.data(hwnd));
            }
            if theme::sync_system_theme() {
                state.theme_changed.set(true);
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        WM_TIMER if wparam.0 == RESTORE_TIMER => {
            if state.add(hwnd).is_ok() {
                let _ = KillTimer(hwnd, RESTORE_TIMER);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            state.remove(hwnd);
            if state.ready.get() {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

fn build_menu(enabled: bool, shortcut: Shortcut, hotkey_available: bool) -> Result<Menu> {
    let menu = Menu(unsafe { CreatePopupMenu()? });
    let check = if enabled { MF_CHECKED } else { MF_UNCHECKED };
    let hotkey_label = crate::i18n::tray_menu_hotkey(shortcut, hotkey_available);
    let startup_label = HSTRING::from(crate::i18n::tray_menu_startup());
    let exit_label = HSTRING::from(crate::i18n::tray_menu_exit());
    unsafe {
        AppendMenuW(
            menu.0,
            MF_STRING,
            CMD_HOTKEY as usize,
            &HSTRING::from(hotkey_label),
        )?;
        AppendMenuW(
            menu.0,
            MF_STRING | check,
            CMD_STARTUP as usize,
            &startup_label,
        )?;
        AppendMenuW(menu.0, MF_SEPARATOR, 0, None)?;
        AppendMenuW(menu.0, MF_STRING, CMD_EXIT as usize, &exit_label)?;
    }
    Ok(menu)
}

unsafe fn show_menu(hwnd: HWND, point: POINT, state: &State) -> Result<()> {
    // Keep Exit available even if registry access is denied. A click on the
    // startup item still reports the actual error instead of guessing a state.
    let enabled = startup::is_enabled().unwrap_or(false);
    let menu = build_menu(enabled, state.shortcut.get(), state.hotkey_available.get())?;
    let _ = SetForegroundWindow(hwnd);
    let command = TrackPopupMenuEx(
        menu.0,
        (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0,
        point.x,
        point.y,
        hwnd,
        None,
    )
    .0 as u32;
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    match command {
        CMD_HOTKEY => state.hotkey_settings_requested.set(true),
        CMD_STARTUP => startup::set_enabled(!startup::is_enabled()?)?,
        CMD_EXIT => {
            PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0))?;
        }
        _ => {}
    }
    Ok(())
}

struct Menu(HMENU);
impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}

struct WindowClass(HINSTANCE);
impl WindowClass {
    fn register(instance: HINSTANCE) -> Result<Self> {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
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

fn tray_icon_size() -> i32 {
    unsafe {
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default();
        let dpi = if !taskbar.is_invalid() {
            let value = GetDpiForWindow(taskbar);
            if value > 0 {
                value
            } else {
                GetDpiForSystem()
            }
        } else {
            GetDpiForSystem()
        };
        GetSystemMetricsForDpi(SM_CXSMICON, dpi.max(96)).clamp(16, 64)
    }
}

struct Icon(HICON);
impl Icon {
    fn new() -> Result<Self> {
        let side = tray_icon_size();
        let (bitmap, bits) = Bitmap::new(side, side)?;
        let pixels = render_icon_pixels(side as usize);
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.as_ptr(), pixels.len());
        }
        // Monochrome mask rows for CreateBitmap must be 16-bit (WORD) aligned.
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
impl Drop for Icon {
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
fn icon_pixels() -> Vec<u8> {
    render_icon_pixels(32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_menu_shows_shortcut_startup_and_exit_with_synchronized_checkmark() -> Result<()> {
        for enabled in [false, true] {
            let menu = build_menu(enabled, Shortcut::default(), true)?;
            unsafe {
                assert_eq!(GetMenuItemCount(menu.0), 4);
                assert_eq!(GetMenuItemID(menu.0, 0), CMD_HOTKEY);
                assert_eq!(GetMenuItemID(menu.0, 1), CMD_STARTUP);
                assert_ne!(GetMenuState(menu.0, 2, MF_BYPOSITION) & MF_SEPARATOR.0, 0);
                assert_eq!(GetMenuItemID(menu.0, 3), CMD_EXIT);
                assert_eq!(
                    GetMenuState(menu.0, CMD_STARTUP, MF_BYCOMMAND) & MF_CHECKED.0,
                    if enabled { MF_CHECKED.0 } else { 0 }
                );
            }
        }
        Ok(())
    }

    #[test]
    fn tray_icon_has_transparent_corners_and_valid_premultiplied_alpha() {
        for size in [16usize, 20, 24, 32] {
            let pixels = render_icon_pixels(size);
            assert_eq!(pixels.len(), size * size * 4);
            assert_eq!(
                pixels[3], 0,
                "top-left corner must stay transparent at {size}px"
            );
            let center = (size / 2) * size + (size / 2);
            assert_eq!(
                pixels[center * 4 + 3],
                255,
                "center must be opaque at {size}px"
            );
            assert!(pixels
                .chunks_exact(4)
                .all(|pixel| pixel[..3].iter().all(|value| *value <= pixel[3])));
        }
        assert_eq!(icon_pixels().len(), 32 * 32 * 4);
    }

    #[test]
    fn embedded_exe_icon_matches_tray_artwork_and_transparency() -> Result<()> {
        use crate::capture::MemoryDc;
        use windows::Win32::Graphics::Gdi::GdiFlush;

        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        for size in [16, 24, 32, 48, 256] {
            let icon = Icon(HICON(unsafe {
                LoadImageW(
                    instance,
                    windows::core::PCWSTR(1usize as *const u16),
                    IMAGE_ICON,
                    size,
                    size,
                    LR_DEFAULTCOLOR,
                )?
                .0
            }));
            let expected = render_icon_pixels(size as usize);
            for background in [0u8, 255] {
                let (bitmap, bits) = Bitmap::new(size, size)?;
                let length = (size * size * 4) as usize;
                unsafe {
                    for pixel in
                        std::slice::from_raw_parts_mut(bits.as_ptr(), length).chunks_exact_mut(4)
                    {
                        pixel.copy_from_slice(&[background, background, background, 255]);
                    }
                }
                let mut memory = MemoryDc::new()?;
                {
                    let target = memory.select(&bitmap)?;
                    unsafe {
                        DrawIconEx(target.dc(), 0, 0, icon.0, size, size, 0, None, DI_NORMAL)?;
                        GdiFlush().ok()?;
                    }
                }
                let actual = unsafe { std::slice::from_raw_parts(bits.as_ptr(), length) };
                for (index, (actual, expected)) in actual
                    .chunks_exact(4)
                    .zip(expected.chunks_exact(4))
                    .enumerate()
                {
                    let transparent = u32::from(background) * (255 - u32::from(expected[3])) / 255;
                    for channel in 0..3 {
                        let blended = u32::from(expected[channel]) + transparent;
                        assert!(u32::from(actual[channel]).abs_diff(blended) <= 2,
                            "embedded {size}px icon differs from tray at pixel {index}, channel {channel}, background {background}");
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "Requires Explorer; briefly adds a tray icon. Exit gooosnip first."]
    fn shell_icon_round_trip_and_window_cleanup() -> Result<()> {
        let _lang = crate::i18n::LanguageGuard::set(crate::i18n::Language::ZhHans);
        let tray = Tray::new(Shortcut::default(), true)?;
        assert!(
            tray.state.added.get(),
            "Explorer did not accept the tray icon"
        );
        let custom = Shortcut::new(
            windows::Win32::UI::Input::KeyboardAndMouse::MOD_CONTROL.0
                | windows::Win32::UI::Input::KeyboardAndMouse::MOD_SHIFT.0,
            0x41,
        )?;
        tray.set_hotkey(custom, false)?;
        assert!(tray.state.added.get());
        let data = tray.state.data(tray.hwnd());
        let length = data.szTip.iter().position(|value| *value == 0).unwrap();
        assert_eq!(
            String::from_utf16_lossy(&data.szTip[..length]),
            "gooosnip · Ctrl+Shift+A 被占用，左键可截图"
        );
        let hwnd = tray.hwnd();
        unsafe {
            SendMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        assert!(!unsafe { IsWindow(hwnd) }.as_bool());
        assert!(!tray.state.added.get());
        let mut message = MSG::default();
        assert!(unsafe { PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE) }.as_bool());
        drop(tray);
        Ok(())
    }
}
