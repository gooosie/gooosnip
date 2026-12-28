//! OCR lives inside the existing frozen overlay. All coordinates are physical
//! crop pixels plus rect.left/top; no viewer window or rescaled screenshot.
use super::*;
use crate::{
    ocr_selection::{self, Selection as TextSelection},
    ocr_service::Ticket,
};
use gooosnip_ocr::Point;
use std::sync::mpsc::TryRecvError;

pub(super) const TIMER: usize = 0x4f43;

#[cfg(test)]
pub(super) const INSPECT: u32 = WM_APP + 90;

#[cfg(test)]
#[derive(Default)]
pub(super) struct Snapshot {
    active: bool,
    busy: bool,
    ready: bool,
    selected: String,
    text: String,
    centers: Vec<POINT>,
    rect: Option<RECT>,
    buttons: Vec<(Action, RECT)>,
    marks: bool,
    particle_time: f32,
    animating: bool,
    text_copy_disabled: bool,
    status: String,
}

#[cfg(test)]
pub(super) fn inspect(state: &State, out: &mut Snapshot) {
    out.rect = state.selection.get().confirmed_rect();
    out.buttons = toolbar_layout(state)
        .unwrap()
        .map(|t| t.buttons)
        .unwrap_or_default();
    out.marks = state.annotations.borrow().has_marks();
    out.particle_time = state.particle_time.get();
    out.animating = state.animating.get();
    if let Some(s) = state.ocr.borrow().as_ref() {
        out.status = s.status_text();
        out.active = true;
        out.busy = s.ticket.is_some();
        out.text_copy_disabled = s.text_copy_disabled();
        if let Some(doc) = s.document.as_ref() {
            out.ready = true;
            out.selected = doc.text();
            out.text = doc.result.text();
            out.centers = doc
                .result
                .lines
                .first()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| POINT {
                            x: s.rect.left
                                + (span.corners.iter().map(|p| p.x).sum::<f32>() / 4.0).round()
                                    as i32,
                            y: s.rect.top
                                + (span.corners.iter().map(|p| p.y).sum::<f32>() / 4.0).round()
                                    as i32,
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
    }
}

pub(super) struct Session {
    pub(super) rect: RECT,
    ticket: Option<Ticket>,
    pub(super) document: Option<TextSelection>,
    hovered_line: Option<usize>,
    status_override: Option<String>,
}

impl Session {
    #[cfg(test)]
    pub(super) fn preview(rect: RECT, document: TextSelection) -> Self {
        Self {
            rect,
            ticket: None,
            document: Some(document),
            hovered_line: Some(1),
            status_override: None,
        }
    }

    fn local(&self, point: POINT) -> Point {
        Point {
            x: (point.x - self.rect.left) as f32,
            y: (point.y - self.rect.top) as f32,
        }
    }

    pub(super) fn text_copy_disabled(&self) -> bool {
        self.document.as_ref().is_none_or(|doc| !doc.has_text())
    }

    pub(super) fn has_selection(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(TextSelection::has_selection)
    }

    pub(super) fn copy_button_label(&self) -> &'static str {
        if self.has_selection() {
            crate::i18n::ocr_copy_selected_btn()
        } else {
            crate::i18n::ocr_copy_all_btn()
        }
    }

    pub(super) fn status_text(&self) -> String {
        if let Some(text) = &self.status_override {
            return text.clone();
        }
        if self.ticket.is_some() {
            return crate::i18n::ocr_recognizing().into();
        }
        let Some(doc) = self.document.as_ref() else {
            return crate::i18n::ocr_no_text().into();
        };
        if !doc.has_text() {
            return crate::i18n::ocr_no_text().into();
        }
        let selected = doc.text();
        if !selected.is_empty() {
            crate::i18n::ocr_selected_count(selected.chars().count())
        } else {
            crate::i18n::ocr_lines_ready(doc.result.lines.len())
        }
    }
}

pub(super) unsafe fn toggle(hwnd: HWND, state: &State) -> Result<()> {
    if !state.ocr_client.is_available() {
        return Ok(());
    }
    if state.ocr.borrow().is_some() {
        stop(hwnd, state);
        return Ok(());
    }
    let Some(rect) = state.selection.get().confirmed_rect() else {
        return Ok(());
    };
    picker::hide(hwnd, state);
    state.annotations.borrow_mut().deselect();
    state.annotations.borrow_mut().tool = None;
    let mut image = state.screen.crop(rect)?;
    let masks = annotation::Redactions::new_with_backdrop(
        &state.annotations.borrow(),
        &image,
        POINT {
            x: rect.left,
            y: rect.top,
        },
        Some(screen_backdrop(&state.screen)),
    );
    masks.blank_for_ocr(&mut image);
    let mut session = Session {
        rect,
        ticket: None,
        document: None,
        hovered_line: None,
        status_override: None,
    };
    match state.ocr_client.submit(image) {
        Ok(ticket) => session.ticket = Some(ticket),
        Err(error) => session.status_override = Some(error.message),
    }
    let busy = session.ticket.is_some();
    state.ocr.replace(Some(session));
    if busy && SetTimer(hwnd, TIMER, 50, None) == 0 {
        stop(hwnd, state);
        return Err(Error::from_win32());
    }
    update_cursor(state, cursor_position(state)?)?;
    let _ = InvalidateRect(hwnd, None, false);
    Ok(())
}

pub(super) unsafe fn stop(hwnd: HWND, state: &State) {
    let old = state.ocr.borrow_mut().take();
    let _ = KillTimer(hwnd, TIMER);
    if old.is_some() && GetCapture() == hwnd {
        let _ = ReleaseCapture();
    }
    drop(old);
    let _ = InvalidateRect(hwnd, None, false);
}

pub(super) unsafe fn poll(hwnd: HWND, state: &State) -> Result<()> {
    let reply = state
        .ocr
        .borrow()
        .as_ref()
        .and_then(|s| s.ticket.as_ref())
        .map(|t| t.receiver.try_recv());
    let result = match reply {
        Some(Ok(result)) => result,
        Some(Err(TryRecvError::Disconnected)) => Err(gooosnip_ocr::OcrError::new(
            "worker",
            crate::i18n::ocr_worker_stopped(),
        )),
        _ => return Ok(()),
    };
    let mut active = state.ocr.borrow_mut();
    let Some(session) = active.as_mut() else {
        return Ok(());
    };
    session.ticket.take();
    match result {
        Ok(result)
            if result.width == (session.rect.right - session.rect.left) as u32
                && result.height == (session.rect.bottom - session.rect.top) as u32 =>
        {
            session.status_override = None;
            session.document = Some(TextSelection::new(result));
        }
        Ok(_) => session.status_override = Some(crate::i18n::ocr_size_mismatch().into()),
        Err(error) => {
            session.status_override = Some(crate::i18n::ocr_failed(&error.message));
        }
    }
    drop(active);
    let _ = KillTimer(hwnd, TIMER);
    let _ = InvalidateRect(hwnd, None, false);
    Ok(())
}

/// Copy selected text if any characters are highlighted; otherwise copy all
/// recognized text and immediately dismiss the overlay so the user can paste
/// without accidentally triggering a new screenshot on the underlying window.
pub(super) unsafe fn copy(hwnd: HWND, state: &State) -> Result<()> {
    let text = state
        .ocr
        .borrow()
        .as_ref()
        .and_then(|s| s.document.as_ref())
        .map(|doc| {
            let selected = doc.text();
            if selected.is_empty() {
                doc.result.text()
            } else {
                selected
            }
        })
        .unwrap_or_default();
    if text.trim().is_empty() {
        return Ok(());
    }
    let owner = if state.clipboard_owner.is_invalid() {
        hwnd
    } else {
        state.clipboard_owner
    };
    match crate::clipboard::copy_text(owner, &text) {
        Ok(()) => {
            finish(hwnd, state, None);
        }
        Err(_) => {
            if let Some(s) = state.ocr.borrow_mut().as_mut() {
                s.status_override = Some(crate::i18n::ocr_clipboard_busy().into());
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
    Ok(())
}

pub(super) unsafe fn select_all(hwnd: HWND, state: &State) {
    if let Some(s) = state.ocr.borrow_mut().as_mut() {
        if let Some(doc) = s.document.as_mut() {
            doc.select_all();
            s.status_override = None;
        }
    }
    let _ = InvalidateRect(hwnd, None, false);
}

pub(super) unsafe fn key(hwnd: HWND, state: &State, wparam: WPARAM) -> Result<()> {
    let control = GetKeyState(VK_CONTROL.0 as i32) < 0;
    if wparam.0 == VK_ESCAPE.0 as usize || (wparam.0 == 0x4f && !control) {
        stop(hwnd, state);
    } else if wparam.0 == VK_RETURN.0 as usize || (control && wparam.0 == 0x43) {
        copy(hwnd, state)?;
    } else if control && wparam.0 == 0x41 {
        select_all(hwnd, state);
    } else if control && wparam.0 == 0x53 {
        perform_action(hwnd, state, Action::Save)?;
    } else if !control {
        let action = match wparam.0 {
            0x56 => Some(Action::Select),
            0x52 => Some(Action::Rectangle),
            0x41 => Some(Action::Arrow),
            0x50 => Some(Action::Pen),
            0x54 => Some(Action::Text),
            0x4d => Some(Action::Redact),
            _ => None,
        };
        if let Some(action) = action {
            perform_action(hwnd, state, action)?;
        }
    }
    if !state.done.get() {
        update_cursor(state, cursor_position(state)?)?;
    }
    Ok(())
}

pub(super) fn begin(state: &State, point: POINT, double: bool) -> bool {
    let mut active = state.ocr.borrow_mut();
    let Some(s) = active.as_mut() else {
        return false;
    };
    let point = s.local(point);
    s.status_override = None;
    let Some(doc) = s.document.as_mut() else {
        return false;
    };
    if double {
        doc.select_line(point);
        false
    } else {
        doc.begin(point)
    }
}

pub(super) fn move_selection(state: &State, point: POINT, end: bool) {
    if let Some(s) = state.ocr.borrow_mut().as_mut() {
        let point = s.local(point);
        if let Some(doc) = s.document.as_mut() {
            doc.update(point);
            if end {
                doc.end();
            }
        }
    }
}

pub(super) fn hover(state: &State, point: POINT) -> bool {
    let mut active = state.ocr.borrow_mut();
    let Some(s) = active.as_mut() else {
        return false;
    };
    let line = if crate::toolbar::contains(s.rect, point) {
        let local = s.local(point);
        s.document.as_ref().and_then(|doc| doc.hit_line(local))
    } else {
        None
    };
    std::mem::replace(&mut s.hovered_line, line) != line
}

pub(super) fn end_drag(state: &State) {
    if let Some(doc) = state
        .ocr
        .borrow_mut()
        .as_mut()
        .and_then(|s| s.document.as_mut())
    {
        doc.end();
    }
}

pub(super) fn text_cursor(state: &State, point: POINT) -> bool {
    state.ocr.borrow().as_ref().is_some_and(|s| {
        s.document.as_ref().is_some_and(|doc| {
            doc.is_dragging()
                || (crate::toolbar::contains(s.rect, point) && doc.hit(s.local(point)).is_some())
        })
    })
}

/// Blend a translucent Live-Text tint over a quad directly into the overlay DIB.
fn blend_quad(
    pixels: &mut [u8],
    screen_w: i32,
    screen_h: i32,
    clip: RECT,
    quad: [Point; 4],
    color_bgr: [u32; 3],
    alpha: u32,
) {
    let left = quad
        .iter()
        .map(|p| p.x.floor() as i32)
        .min()
        .unwrap()
        .max(clip.left)
        .max(0);
    let right = quad
        .iter()
        .map(|p| p.x.ceil() as i32)
        .max()
        .unwrap()
        .min(clip.right)
        .min(screen_w);
    let top = quad
        .iter()
        .map(|p| p.y.floor() as i32)
        .min()
        .unwrap()
        .max(clip.top)
        .max(0);
    let bottom = quad
        .iter()
        .map(|p| p.y.ceil() as i32)
        .max()
        .unwrap()
        .min(clip.bottom)
        .min(screen_h);
    let inv = 255 - alpha;
    for y in top..bottom {
        for x in left..right {
            if ocr_selection::in_quad(
                quad,
                Point {
                    x: x as f32 + 0.5,
                    y: y as f32 + 0.5,
                },
                0.0,
            ) {
                let p = &mut pixels[(y as usize * screen_w as usize + x as usize) * 4..][..4];
                for (channel, color) in p[..3].iter_mut().zip(color_bgr) {
                    *channel = ((u32::from(*channel) * inv + color * alpha) / 255) as u8;
                }
            }
        }
    }
}

pub(super) unsafe fn draw(dc: HDC, state: &State) -> Result<()> {
    let active = state.ocr.borrow();
    let Some(s) = active.as_ref() else {
        return Ok(());
    };
    let Some(doc) = s.document.as_ref() else {
        return Ok(());
    };
    let _ = dc;
    // The DIB belongs to State.buffer for this entire call. Finish all queued
    // GDI writes before touching pixels; no GDI calls occur while this slice lives.
    GdiFlush().ok()?;
    let pixels =
        std::slice::from_raw_parts_mut(state.buffer_bits.as_ptr(), state.screen.pixels.len());
    let accent = crate::theme::palette().accent;
    let accent_bgr = [
        u32::from(accent.b),
        u32::from(accent.g),
        u32::from(accent.r),
    ];

    // 1. Subtle Live-Text ambient tint + whisper bottom baseline under each
    //    detected text line — zero harsh debug wireframe boxes.
    for (idx, line) in doc.result.lines.iter().enumerate() {
        let quad = line.corners.map(|p| Point {
            x: p.x + s.rect.left as f32,
            y: p.y + s.rect.top as f32,
        });
        let hovered = s.hovered_line == Some(idx);
        let fill_alpha = if hovered { 34 } else { 16 };
        blend_quad(
            pixels,
            state.screen.width,
            state.screen.height,
            s.rect,
            quad,
            accent_bgr,
            fill_alpha,
        );
        // Delicate bottom baseline hint so white-on-white lines remain discoverable.
        let base_top = [
            Point {
                x: quad[3].x,
                y: quad[3].y - 1.5,
            },
            Point {
                x: quad[2].x,
                y: quad[2].y - 1.5,
            },
            quad[2],
            quad[3],
        ];
        blend_quad(
            pixels,
            state.screen.width,
            state.screen.height,
            s.rect,
            base_top,
            accent_bgr,
            if hovered { 105 } else { 58 },
        );
    }

    // 2. Crisp translucent electric-cobalt text selection highlight.
    for quad in doc.highlights() {
        let quad = quad.map(|p| Point {
            x: p.x + s.rect.left as f32,
            y: p.y + s.rect.top as f32,
        });
        blend_quad(
            pixels,
            state.screen.width,
            state.screen.height,
            s.rect,
            quad,
            accent_bgr,
            84,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    struct Dpi(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT);
    impl Drop for Dpi {
        fn drop(&mut self) {
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
    fn dpi() -> Dpi {
        Dpi(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
    fn snapshot(hwnd: HWND) -> Snapshot {
        let mut out = Snapshot::default();
        unsafe {
            SendMessageW(
                hwnd,
                INSPECT,
                WPARAM(0),
                LPARAM((&mut out as *mut Snapshot) as isize),
            );
        }
        out
    }
    fn wait_ready(hwnd: HWND) -> Snapshot {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let state = snapshot(hwnd);
            if state.active && !state.busy {
                return state;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "inline OCR did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    #[test]
    #[ignore = "Exercises inline empty/error states without touching the clipboard. Exit gooosnip first."]
    fn native_empty_and_failed_ocr_keep_the_same_frozen_selection() -> Result<()> {
        use gooosnip_ocr::{BgraImage, OcrBackend, OcrError, OcrResult};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        struct Backend(Arc<AtomicUsize>);
        impl OcrBackend for Backend {
            fn name(&self) -> &'static str {
                "inline-test"
            }
            fn recognize(&mut self, image: BgraImage<'_>) -> gooosnip_ocr::Result<OcrResult> {
                assert!(
                    image.pixels.iter().all(|&v| v == 255),
                    "OCR received private pixels or particle noise"
                );
                if self.0.fetch_add(1, Ordering::SeqCst) > 0 {
                    return Err(OcrError::new("recognize", "test failure"));
                }
                Ok(OcrResult {
                    backend: self.name(),
                    width: image.width,
                    height: image.height,
                    lines: vec![],
                })
            }
        }
        let _dpi = dpi();
        let previous = unsafe { GetForegroundWindow() };
        let calls = Arc::new(AtomicUsize::new(0));
        let service = crate::ocr_service::Service::with_test_backend(move || {
            Ok(Box::new(Backend(calls.clone())))
        })
        .unwrap();
        let (bitmap, bits) = Bitmap::new(800, 600)?;
        let mut pixels = vec![255; 800 * 600 * 4];
        for y in 191..207 {
            for x in 200..370 {
                let i = (y * 800 + x) * 4;
                pixels[i..i + 4].copy_from_slice(&[0, 0, 255, 255]);
            }
        }
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.as_ptr(), pixels.len());
        }
        let screen = CapturedScreen {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            bitmap,
            pixels,
        };
        let driver = std::thread::spawn(move || {
            let _dpi = dpi();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let hwnd = loop {
                if let Ok(hwnd) = unsafe { FindWindowW(CLASS_NAME, None) } {
                    break hwnd;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            struct Close(HWND);
            impl Drop for Close {
                fn drop(&mut self) {
                    unsafe {
                        let _ = PostMessageW(self.0, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
            let _close = Close(hwnd);
            let send = |m, x: i32, y: i32| unsafe {
                SendMessageW(
                    hwnd,
                    m,
                    WPARAM(0),
                    LPARAM((x as u16 as usize | ((y as u16 as usize) << 16)) as isize),
                );
            };
            let action = |a| {
                let state = snapshot(hwnd);
                let r = state
                    .buttons
                    .iter()
                    .find(|(action, _)| *action == a)
                    .unwrap()
                    .1;
                let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
                send(WM_LBUTTONDOWN, x, y);
                send(WM_LBUTTONUP, x, y);
            };
            send(WM_LBUTTONDOWN, 80, 80);
            send(WM_MOUSEMOVE, 700, 450);
            send(WM_LBUTTONUP, 700, 450);
            let rect = snapshot(hwnd).rect;
            unsafe {
                SendMessageW(hwnd, WM_KEYDOWN, WPARAM(0x4d), LPARAM(0));
            }
            send(WM_LBUTTONDOWN, 190, 187);
            send(WM_MOUSEMOVE, 380, 211);
            send(WM_LBUTTONUP, 380, 211);
            let start = snapshot(hwnd).particle_time;
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while snapshot(hwnd).particle_time == start {
                assert!(
                    std::time::Instant::now() < until,
                    "particle animation did not start"
                );
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            assert!(snapshot(hwnd).animating);
            action(Action::Ocr);
            let empty = wait_ready(hwnd);
            assert!(!empty.animating);
            assert!(empty.ready && empty.text.is_empty() && empty.text_copy_disabled);
            assert_eq!(empty.rect, rect);
            action(Action::OcrCopyText);
            assert!(unsafe { IsWindow(hwnd) }.as_bool());
            assert!(snapshot(hwnd).active);
            action(Action::Ocr);
            action(Action::Ocr);
            let failed = wait_ready(hwnd);
            assert!(!failed.ready && failed.text_copy_disabled);
            assert!(failed.status.contains("test failure"));
            assert_eq!(failed.rect, rect);
            unsafe {
                SendMessageW(hwnd, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            }
            assert!(!snapshot(hwnd).active);
            assert_eq!(snapshot(hwnd).rect, rect);
            action(Action::Copy);
        });
        let output = select_region_with_ocr(screen, service.client(), HWND::default());
        driver.join().expect("inline status test panicked");
        unsafe {
            let _ = SetForegroundWindow(previous);
        }
        let image = output?.unwrap().image;
        let row = &image.pixels[((199 - 80) * 620 + 120) * 4..][..170 * 4];
        assert!(row.chunks_exact(4).all(|p| p != [0, 0, 255, 255]));
        assert!(row.chunks_exact(4).any(|p| p[0] < 200));
        Ok(())
    }

    #[test]
    #[ignore = "Runs OCR and drags characters inside the same frozen overlay. Exit gooosnip first."]
    fn native_inline_ocr_keeps_selection_selects_text_and_restores_screenshot() -> Result<()> {
        let _dpi = dpi();
        let previous = unsafe { GetForegroundWindow() };
        let (bitmap, bits) = Bitmap::new(800, 600)?;
        let pixels = unsafe { std::slice::from_raw_parts_mut(bits.as_ptr(), 800 * 600 * 4) };
        pixels.fill(255);
        let mut memory = MemoryDc::new()?;
        {
            let dc = memory.select(&bitmap)?;
            let font = TooltipFont::with_size_weight(96, 32, FW_NORMAL)?;
            unsafe {
                let saved = SaveDC(dc.dc());
                let _saved = SavedDc { dc: dc.dc(), saved };
                SelectObject(dc.dc(), font.handle);
                SetBkMode(dc.dc(), TRANSPARENT);
                SetTextColor(dc.dc(), COLORREF(0x202020));
                for (i, text) in ["截图文字识别测试", "Rust FFI 12345", "Hello RapidOCR 2026"]
                    .iter()
                    .enumerate()
                {
                    TextOutW(
                        dc.dc(),
                        120,
                        120 + 48 * i as i32,
                        &text.encode_utf16().collect::<Vec<_>>(),
                    )
                    .ok()?;
                }
                GdiFlush().ok()?;
            }
        }
        let mut pixels = pixels.to_vec();
        for p in pixels.chunks_exact_mut(4) {
            p[3] = 255;
        }
        let screen = CapturedScreen {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            bitmap,
            pixels,
        };
        let driver = std::thread::spawn(move || -> Result<()> {
            let _dpi = dpi();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let hwnd = loop {
                if let Ok(hwnd) = unsafe { FindWindowW(CLASS_NAME, None) } {
                    break hwnd;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            struct Close(HWND);
            impl Drop for Close {
                fn drop(&mut self) {
                    unsafe {
                        let _ = PostMessageW(self.0, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
            let _close = Close(hwnd);
            let send = |message, p: POINT| unsafe {
                SendMessageW(
                    hwnd,
                    message,
                    WPARAM(0),
                    LPARAM((p.x as u16 as usize | ((p.y as u16 as usize) << 16)) as isize),
                );
            };
            let click = |p| {
                send(WM_LBUTTONDOWN, p);
                send(WM_LBUTTONUP, p);
            };
            let action = |action| {
                let state = snapshot(hwnd);
                let button = state.buttons.iter().find(|(a, _)| *a == action).unwrap().1;
                click(POINT {
                    x: (button.left + button.right) / 2,
                    y: (button.top + button.bottom) / 2,
                });
            };
            send(WM_LBUTTONDOWN, POINT { x: 80, y: 80 });
            send(WM_MOUSEMOVE, POINT { x: 700, y: 450 });
            send(WM_LBUTTONUP, POINT { x: 700, y: 450 });
            let rect = snapshot(hwnd).rect;
            action(Action::Rectangle);
            send(WM_LBUTTONDOWN, POINT { x: 380, y: 300 });
            send(WM_MOUSEMOVE, POINT { x: 550, y: 350 });
            send(WM_LBUTTONUP, POINT { x: 550, y: 350 });
            assert!(snapshot(hwnd).marks);
            action(Action::Redact);
            send(WM_LBUTTONDOWN, POINT { x: 116, y: 215 });
            send(WM_MOUSEMOVE, POINT { x: 496, y: 257 });
            send(WM_LBUTTONUP, POINT { x: 496, y: 257 });
            action(Action::Ocr);
            let state = wait_ready(hwnd);
            assert!(state.ready && !state.text_copy_disabled);
            assert_eq!(state.rect, rect);
            assert!(state.text.contains("截图文字识别测试"));
            assert!(!state.text.contains("RapidOCR") && !state.text.contains("2026"));
            assert!(unsafe { IsWindow(hwnd) }.as_bool());
            send(WM_LBUTTONDOWN, state.centers[1]);
            send(WM_MOUSEMOVE, state.centers[3]);
            send(WM_LBUTTONUP, state.centers[3]);
            let selected = snapshot(hwnd);
            assert_eq!(selected.selected, "图文字");
            assert!(!selected.text_copy_disabled);
            assert_eq!(selected.rect, rect);
            super::super::tests::capture_native_preview(hwnd, "ocr-inline-preview.png")?;
            send(WM_LBUTTONDBLCLK, state.centers[2]);
            assert_eq!(snapshot(hwnd).selected, "截图文字识别测试");
            // Exit OCR without dismissing the selection, then cancel a pending retry.
            unsafe {
                SendMessageW(hwnd, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            }
            assert!(!snapshot(hwnd).active);
            assert_eq!(snapshot(hwnd).rect, rect);
            action(Action::Ocr);
            unsafe {
                SendMessageW(hwnd, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
            assert!(!snapshot(hwnd).active);
            assert_eq!(snapshot(hwnd).rect, rect);
            action(Action::Copy);
            Ok(())
        });
        let output = select_region(screen);
        driver.join().expect("inline OCR driver panicked")?;
        unsafe {
            let _ = SetForegroundWindow(previous);
        }
        let output = output?.expect("OCR canceled the entire screenshot");
        assert!(matches!(output.target, OutputTarget::Clipboard));
        assert_eq!((output.image.width, output.image.height), (620, 370));
        let changed = (220..275usize)
            .flat_map(|y| (295..480usize).map(move |x| (y * 620 + x) * 4))
            .filter(|i| output.image.pixels[*i..*i + 3] != [255; 3])
            .count();
        assert!(
            changed > 100,
            "Exiting OCR lost the original annotation document"
        );
        Ok(())
    }
}
