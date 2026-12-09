#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(target_os = "windows"))]
compile_error!("gooosnip only supports Windows 10/11.");

mod annotation;
mod app_icon;
mod capture;
mod clipboard;
mod hotkey;
mod hotkey_settings;
mod i18n;
mod ocr_selection;
mod ocr_service;
mod overlay;
mod pin;
mod plugins;
mod save;
mod selection;
mod snap;
mod startup;
mod text_editor;
mod theme;
mod toolbar;
mod tray;

use hotkey::Hotkey;
use windows::{
    core::{w, Error, Result, HSTRING},
    Win32::{
        Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND},
        System::Threading::CreateMutexW,
        UI::{
            HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
            WindowsAndMessaging::*,
        },
    },
};

fn main() {
    // This must precede window creation, screen metrics and all other UI APIs.
    let dpi = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if let Err(error) = dpi.and_then(|()| run()) {
        report_error(&error);
    }
}

fn run() -> Result<()> {
    let _com = save::ComApartment::initialize()?;
    let Some(_instance) = Instance::acquire()? else {
        return Ok(());
    };
    let _ = i18n::initialize();
    let _ = theme::initialize();
    let mut hotkey = Hotkey::new()?;
    let tray = tray::Tray::new(hotkey.shortcut(), hotkey.registered())?;
    let mut pins = pin::PinBoard::new(tray.hwnd())?;
    let ocr = ocr_service::Service::discover()
        .map_err(|e| Error::new(windows::Win32::Foundation::E_FAIL, e.to_string()))?;
    eprintln!(
        "gooosnip: tray ready; {} {}",
        hotkey.shortcut(),
        if hotkey.registered() {
            "registered"
        } else {
            "occupied; waiting for release"
        }
    );

    let mut message = MSG::default();
    loop {
        let status = unsafe { GetMessageW(&mut message, None, 0, 0) }.0;
        if status == -1 {
            return Err(Error::from_win32());
        }
        if status == 0 {
            return Ok(());
        }
        if message.message == WM_TIMER
            && message.hwnd.is_invalid()
            && hotkey.retry_timer() == Some(message.wParam.0)
        {
            if hotkey.retry()? {
                tray.set_hotkey(hotkey.shortcut(), true)?;
                eprintln!("gooosnip: {} registered", hotkey.shortcut());
            }
        } else if message.message == WM_HOTKEY && hotkey.matches(message.wParam.0) {
            // select_region runs a modal message loop that discards WM_HOTKEY.
            // There can only be one capture/overlay alive at a time.
            let result = snip(tray.hwnd(), &mut pins, &ocr);
            // Also discard hotkeys queued just before the overlay closed.
            let mut pending = MSG::default();
            unsafe {
                while PeekMessageW(&mut pending, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE).as_bool() {}
            }
            if let Err(error) = result {
                report_error(&error);
            }
        } else {
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if tray.take_hotkey_settings_request() {
            let result = hotkey_settings::show(tray.hwnd(), &mut hotkey);
            // A request queued during the modal editor must not reopen it or snip.
            let _ = tray.take_hotkey_settings_request();
            let _ = tray.take_snip_request();
            tray.set_hotkey(hotkey.shortcut(), hotkey.registered())?;
            eprintln!(
                "gooosnip: shortcut {}{}",
                hotkey.shortcut(),
                if hotkey.registered() {
                    " registered"
                } else {
                    " occupied; waiting for release"
                }
            );
            if let Err(error) = result {
                report_error(&error);
            }
        } else if tray.take_snip_request() {
            let result = snip(tray.hwnd(), &mut pins, &ocr);
            let _ = tray.take_snip_request();
            let mut pending = MSG::default();
            unsafe {
                while PeekMessageW(&mut pending, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE).as_bool() {}
            }
            if let Err(error) = result {
                report_error(&error);
            }
        }
        if tray.take_theme_changed() {
            pins.refresh_theme();
        }
        pins.reap_closed();
    }
}

fn snip(clipboard_owner: HWND, pins: &mut pin::PinBoard, ocr: &ocr_service::Service) -> Result<()> {
    let frozen = capture::CapturedScreen::capture()?;
    if let Some(output) = overlay::select_region_with_ocr(frozen, ocr.client(), clipboard_owner)? {
        match output.target {
            overlay::OutputTarget::Clipboard => {
                clipboard::copy_image(clipboard_owner, &output.image)?
            }
            overlay::OutputTarget::Save(path) => save::write_png(&path, &output.image)?,
            overlay::OutputTarget::Pin => pins.pin(output.image, output.origin)?,
        }
    }
    Ok(())
}

fn report_error(error: &Error) {
    let text = HSTRING::from(format!("gooosnip: {error}"));
    unsafe {
        MessageBoxW(None, &text, w!("gooosnip"), MB_OK | MB_ICONERROR);
    }
}

struct Instance(HANDLE);

impl Instance {
    fn acquire() -> Result<Option<Self>> {
        Self::named(w!("Local\\gooosnip.6c31770f-79f6-4d28-a310-8f57507852d4"))
    }

    fn named(name: windows::core::PCWSTR) -> Result<Option<Self>> {
        let handle = unsafe { CreateMutexW(None, false, name)? };
        let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let instance = Self(handle);
        Ok(if exists { None } else { Some(instance) })
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub(crate) struct Window(pub HWND);

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.0).as_bool() {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_instance_is_rejected_until_the_first_handle_is_closed() -> Result<()> {
        let name = HSTRING::from(format!(
            "Local\\gooosnip.Test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let name = windows::core::PCWSTR(name.as_ptr());
        let first = Instance::named(name)?;
        assert!(first.is_some());
        assert!(Instance::named(name)?.is_none());
        drop(first);
        assert!(Instance::named(name)?.is_some());
        Ok(())
    }
}
