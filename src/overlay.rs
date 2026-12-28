mod ocr;
mod picker;
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    path::PathBuf,
    time::Instant,
};
use windows::{
    core::{w, Error, Result, HSTRING},
    Win32::{
        Foundation::{BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            Controls::{EM_LIMITTEXT, EM_LINESCROLL, EM_SCROLLCARET, EM_SETMARGINS, EM_UNDO},
            HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI},
            Input::Ime::{
                ImmAssociateContext, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
                GCS_COMPSTR, HIMC,
            },
            Input::KeyboardAndMouse::{
                GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL,
                VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT,
                VK_UP,
            },
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

use crate::{
    annotation::{self, Document, ObjectHit, Renderer, Style, Tool},
    capture::{Bitmap, CapturedScreen, CroppedImage, MemoryDc},
    selection::{handle_points, Hit, Selection},
    snap::WindowTargets,
    text_editor,
    theme::{self, PanelStyle},
    toolbar::{Action, Toolbar, ToolbarConfig},
    Window,
};

const CLASS_NAME: windows::core::PCWSTR = w!("gooosnip.FrozenOverlay");
const TEXT_RESIZE_MESSAGE: u32 = WM_APP + 27;
const PARTICLE_TIMER: usize = 0x4d53;

pub(crate) struct SelectionOutput {
    pub(crate) image: CroppedImage,
    pub(crate) target: OutputTarget,
    pub(crate) origin: POINT,
}

pub(crate) enum OutputTarget {
    Clipboard,
    Save(PathBuf),
    Pin,
}

struct State {
    screen: CapturedScreen,
    monitors: Vec<RECT>,
    cursors: PointerCursors,
    loupe: Cell<Option<picker::Loupe>>,
    dimmed: Bitmap,
    buffer: Bitmap,
    tooltip_fonts: RefCell<Vec<TooltipFont>>,
    loupe_fonts: RefCell<Vec<picker::LoupeFonts>>,
    selection: Cell<Selection>,
    window_targets: WindowTargets,
    drag_threshold: POINT,
    hovered_button: Cell<Option<Action>>,
    pressed_button: Cell<Option<Action>>,
    saving: Cell<bool>,
    target: RefCell<OutputTarget>,
    done: Cell<bool>,
    result: Cell<Option<RECT>>,
    error: RefCell<Option<Error>>,
    annotations: RefCell<Document>,
    renderer: Renderer,
    annotation_surface: RefCell<Option<AnnotationSurface>>,
    animation_start: Instant,
    animations_enabled: bool,
    particle_time: Cell<f32>,
    animating: Cell<bool>,
    redaction_fades: RefCell<Vec<(usize, f32)>>,
    text_input: RefCell<Option<TextInput>>,
    resizing_text: Cell<bool>,
    ocr_client: crate::ocr_service::Client,
    clipboard_owner: HWND,
    ocr: RefCell<Option<ocr::Session>>,
    buffer_bits: std::ptr::NonNull<u8>,
}

impl State {
    fn with_tooltip_font<T>(
        &self,
        dpi: i32,
        draw: impl FnOnce(&TooltipFont) -> Result<T>,
    ) -> Result<T> {
        let dpi = dpi.clamp(96, 768);
        let mut fonts = self.tooltip_fonts.borrow_mut();
        let index = if let Some(index) = fonts.iter().position(|font| font.dpi == dpi) {
            index
        } else {
            fonts.push(TooltipFont::for_dpi(dpi as u32)?);
            fonts.len() - 1
        };
        draw(&fonts[index])
    }

    fn with_loupe_fonts<T>(
        &self,
        dpi: i32,
        draw: impl FnOnce(&picker::LoupeFonts) -> Result<T>,
    ) -> Result<T> {
        let dpi = dpi.clamp(96, 768);
        let mut fonts = self.loupe_fonts.borrow_mut();
        let index = if let Some(index) = fonts.iter().position(|font| font.dpi == dpi) {
            index
        } else {
            fonts.push(picker::LoupeFonts::for_dpi(dpi)?);
            fonts.len() - 1
        };
        draw(&fonts[index])
    }
}

struct AnnotationSurface {
    rect: RECT,
    revision: u64,
    inline: bool,
    masks: annotation::Redactions,
    next_frame: Cell<Instant>,
    bits: std::ptr::NonNull<u8>,
    bitmap: Bitmap,
}
impl AnnotationSurface {
    fn animate(&self, seconds: f32, hwnd: HWND, mut loupe: Option<picker::Loupe>) -> Result<()> {
        let len = crate::capture::pixel_len(
            self.rect.right - self.rect.left,
            self.rect.bottom - self.rect.top,
        )?;
        // The bitmap owns this top-down DIB. Finish queued reads before writing it,
        // and release the slice before calling any more window functions.
        unsafe {
            GdiFlush().ok()?;
            self.masks.animate_paint(
                std::slice::from_raw_parts_mut(self.bits.as_ptr(), len),
                seconds,
            );
        }
        for mut r in self.masks.animated_rects() {
            r.left += self.rect.left;
            r.right += self.rect.left;
            r.top += self.rect.top;
            r.bottom += self.rect.top;
            if let Some(panel) = loupe.filter(|panel| panel.samples_region(r)) {
                panel.invalidate(hwnd);
                loupe = None;
            }
            unsafe {
                let _ = InvalidateRect(hwnd, Some(&r), false);
            }
        }
        Ok(())
    }
}
struct TextInput {
    window: Window,
    _font: TooltipFont,
    point: POINT,
    bounds: RECT,
    clip: RECT,
    style: Style,
    index: Option<usize>,
    background: BackgroundBrush,
    background_bounds: RECT,
    _background_bitmap: Bitmap,
}

struct BackgroundBrush(HBRUSH);
impl Drop for BackgroundBrush {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

/// Owns the frozen screen until the modal overlay has been fully destroyed.
/// All reentrant window callbacks share only &State; mutable interaction fields
/// use Cell, with no Rust mutable borrow held across synchronous Win32 calls.
#[cfg(test)]
fn select_region(screen: CapturedScreen) -> Result<Option<SelectionOutput>> {
    let service = crate::ocr_service::Service::discover()
        .map_err(|e| Error::new(windows::Win32::Foundation::E_FAIL, e.to_string()))?;
    select_region_with_ocr(screen, service.client(), HWND::default())
}

fn prepare_overlay(
    screen: CapturedScreen,
    ocr_client: crate::ocr_service::Client,
    clipboard_owner: HWND,
) -> Result<Box<State>> {
    // Snapshot before creating the overlay; hit testing must see the same
    // windows as the frozen screenshot, never this full-screen popup itself.
    let window_targets = WindowTargets::snapshot(screen.x, screen.y, screen.width, screen.height);
    let monitors = snapshot_monitors(&screen);
    let dimmed = Bitmap::dimmed(&screen)?;
    let (buffer, buffer_bits) = Bitmap::new(screen.width, screen.height)?;
    let selection = Selection::new(screen.width, screen.height);
    let state = Box::new(State {
        screen,
        monitors,
        cursors: PointerCursors::load()?,
        loupe: Cell::new(None),
        dimmed,
        buffer,
        tooltip_fonts: RefCell::new(Vec::new()),
        loupe_fonts: RefCell::new(Vec::new()),
        selection: Cell::new(selection),
        window_targets,
        drag_threshold: unsafe {
            POINT {
                x: GetSystemMetrics(SM_CXDRAG).max(1),
                y: GetSystemMetrics(SM_CYDRAG).max(1),
            }
        },
        hovered_button: Cell::new(None),
        pressed_button: Cell::new(None),
        saving: Cell::new(false),
        target: RefCell::new(OutputTarget::Clipboard),
        done: Cell::new(false),
        result: Cell::new(None),
        error: RefCell::new(None),
        annotations: RefCell::new(Document::default()),
        renderer: Renderer::new()?,
        annotation_surface: RefCell::new(None),
        animation_start: Instant::now(),
        animations_enabled: system_animations_enabled(),
        particle_time: Cell::new(0.0),
        animating: Cell::new(false),
        redaction_fades: RefCell::new(Vec::new()),
        text_input: RefCell::new(None),
        resizing_text: Cell::new(false),
        ocr_client,
        clipboard_owner,
        ocr: RefCell::new(None),
        buffer_bits,
    });
    if let Ok(point) = cursor_position(&state) {
        let mut selection = state.selection.get();
        selection.preview_window(state.window_targets.at(point));
        state.selection.set(selection);
    }
    Ok(state)
}

pub(crate) fn select_region_with_ocr(
    screen: CapturedScreen,
    ocr_client: crate::ocr_service::Client,
    clipboard_owner: HWND,
) -> Result<Option<SelectionOutput>> {
    crate::i18n::sync_system_language();
    theme::sync_system_theme();
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let _class = WindowClass::register(instance)?;
    let state = prepare_overlay(screen, ocr_client, clipboard_owner)?;
    // state is boxed before passing its address, and outlives Window's Drop.
    let window = Window(unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS_NAME,
            w!("gooosnip selection"),
            WS_POPUP | WS_CLIPCHILDREN,
            state.screen.x,
            state.screen.y,
            state.screen.width,
            state.screen.height,
            None,
            None,
            instance,
            Some((&*state as *const State).cast()),
        )?
    });
    unsafe {
        // Consume a launcher's initial show preference (e.g. SW_HIDE) before
        // explicitly showing the overlay requested by the user hotkey.
        let _ = ShowWindow(window.0, SW_SHOW);
        SetWindowPos(
            window.0,
            HWND_TOPMOST,
            state.screen.x,
            state.screen.y,
            state.screen.width,
            state.screen.height,
            SWP_SHOWWINDOW,
        )?;
        // Keep single-key shortcuts (C/R/A/P/T/V/M/O) reliable under CJK IMEs
        // without affecting the child EDIT control created for text annotations.
        let _ = ImmAssociateContext(window.0, HIMC::default());
        let _ = SetForegroundWindow(window.0);
        let _ = SetFocus(window.0);
        let point = cursor_position(&state)?;
        picker::sync(window.0, &state, point)?;
        update_cursor(&state, point)?;
        let _ = UpdateWindow(window.0);
    }

    let mut message = MSG::default();
    while !state.done.get() {
        let status = unsafe { GetMessageW(&mut message, None, 0, 0) }.0;
        if status == -1 {
            return Err(Error::from_win32());
        }
        if status == 0 {
            // Preserve a quit request for the application's outer message loop.
            unsafe {
                PostQuitMessage(message.wParam.0 as i32);
            }
            return Ok(None);
        }
        if message.message == WM_HOTKEY {
            continue;
        }
        if handle_text_key(window.0, &state, &message)? {
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    // Explicitly close before cropping or handing pixels to the caller.
    drop(window);
    if let Some(error) = state.error.borrow_mut().take() {
        return Err(error);
    }
    state
        .result
        .get()
        .map(|rect| {
            let mut image = state.screen.crop(rect)?;
            state.renderer.render_with_backdrop(
                &mut image,
                POINT {
                    x: rect.left,
                    y: rect.top,
                },
                &state.annotations.borrow(),
                state.particle_time.get(),
                false,
                Some(screen_backdrop(&state.screen)),
            )?;
            Ok(SelectionOutput {
                image,
                target: state.target.replace(OutputTarget::Clipboard),
                origin: POINT {
                    x: state.screen.x + rect.left,
                    y: state.screen.y + rect.top,
                },
            })
        })
        .transpose()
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
    if message == WM_NCDESTROY {
        state.done.set(true);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    match handle_message(hwnd, message, wparam, lparam, state) {
        Ok(result) => result,
        Err(error) => {
            *state.error.borrow_mut() = Some(error);
            finish(hwnd, state, None);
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
        #[cfg(test)]
        ocr::INSPECT => {
            ocr::inspect(state, &mut *(lparam.0 as *mut ocr::Snapshot));
        }
        WM_TIMER if wparam.0 == ocr::TIMER => ocr::poll(hwnd, state)?,
        WM_TIMER if wparam.0 == PARTICLE_TIMER => {
            if state.animating.get() && !state.saving.get() {
                if let Some(surface) = state.annotation_surface.borrow().as_ref() {
                    let now = Instant::now();
                    if now >= surface.next_frame.get() {
                        let seconds = now.duration_since(state.animation_start).as_secs_f32();
                        surface.animate(seconds, hwnd, state.loupe.get())?;
                        state.particle_time.set(seconds);
                        // Leave time for input and painting on slower machines.
                        // Fast frames still run at the normal 33 ms cadence.
                        surface.next_frame.set(Instant::now() + now.elapsed() / 2);
                    }
                }
            }
        }
        WM_KEYDOWN if state.ocr.borrow().is_some() => ocr::key(hwnd, state, wparam)?,
        WM_KEYDOWN
            if wparam.0 == 0x43
                && state.loupe.get().is_some()
                && GetKeyState(VK_CONTROL.0 as i32) >= 0
                && GetKeyState(VK_MENU.0 as i32) >= 0 =>
        {
            if lparam.0 & (1 << 30) == 0 {
                picker::copy(hwnd, state, crate::clipboard::copy_text);
            }
        }
        WM_SYSKEYDOWN if wparam.0 == VK_ESCAPE.0 as usize && state.ocr.borrow().is_some() => {
            ocr::stop(hwnd, state)
        }
        TEXT_RESIZE_MESSAGE => {
            let edit = state
                .text_input
                .borrow()
                .as_ref()
                .map(|input| input.window.0);
            if edit == Some(HWND(wparam.0 as *mut _)) {
                resize_text_input(hwnd, state)?;
            }
        }
        WM_PAINT => {
            let paint = Paint::begin(hwnd);
            paint_frame(&paint, state)?;
            let animate = state.animations_enabled
                && state.annotation_surface.borrow().as_ref().is_some_and(|s| {
                    !s.inline
                        && state.selection.get().rect() == Some(s.rect)
                        && s.masks.has_animated_particles()
                });
            if animate != state.animating.get() {
                if animate {
                    let started = SetTimer(hwnd, PARTICLE_TIMER, 33, None) != 0;
                    state.animating.set(started);
                    if !started && !state.redaction_fades.borrow().is_empty() {
                        // Never leave a committed mask frozen in its blur transition.
                        state.redaction_fades.borrow_mut().clear();
                        state.annotation_surface.borrow_mut().take();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                } else {
                    let _ = KillTimer(hwnd, PARTICLE_TIMER);
                    state.animating.set(false);
                }
            }
        }
        WM_SETCURSOR => {
            update_cursor(state, cursor_position(state)?)?;
            return Ok(LRESULT(1));
        }
        WM_ERASEBKGND => return Ok(LRESULT(1)),
        WM_CTLCOLOREDIT => {
            let dc = HDC(wparam.0 as *mut _);
            let color = state
                .text_input
                .borrow()
                .as_ref()
                .map(|input| input.style.argb())
                .unwrap_or(annotation::COLORS[0]);
            SetTextColor(dc, argb_colorref(color));
            SetBkMode(dc, TRANSPARENT);
            SetBrushOrgEx(dc, 0, 0, None).ok()?;
            let brush = state
                .text_input
                .borrow()
                .as_ref()
                .map(|input| input.background.0)
                .unwrap_or(HBRUSH(GetStockObject(NULL_BRUSH).0));
            return Ok(LRESULT(brush.0 as isize));
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let point = mouse_position(state, lparam)?;
            commit_text(hwnd, state)?;
            let _ = SetFocus(hwnd);
            if let Some(toolbar) = toolbar_layout(state)? {
                if toolbar.contains(point) {
                    let button = toolbar.hit_test(point).filter(|action| {
                        !is_action_disabled(
                            *action,
                            &state.annotations.borrow(),
                            state.ocr.borrow().as_ref(),
                        )
                    });
                    state.hovered_button.set(toolbar.hit_test(point));
                    state.pressed_button.set(button);
                    if button.is_some() {
                        SetCapture(hwnd);
                    }
                    update_cursor(state, point)?;
                    let _ = InvalidateRect(hwnd, None, false);
                    return Ok(LRESULT(0));
                }
            }
            state.hovered_button.set(None);
            let inline_rect = state.ocr.borrow().as_ref().map(|s| s.rect);
            if let Some(rect) = inline_rect {
                if crate::toolbar::contains(rect, point) {
                    if ocr::begin(state, point, message == WM_LBUTTONDBLCLK) {
                        SetCapture(hwnd);
                    }
                    update_cursor(state, point)?;
                    let _ = InvalidateRect(hwnd, None, false);
                    return Ok(LRESULT(0));
                }
                ocr::stop(hwnd, state);
                update_cursor(state, point)?;
                return Ok(LRESULT(0));
            }
            if let Some(rect) = state.selection.get().confirmed_rect() {
                let tool = state.annotations.borrow().tool;
                let hit = state
                    .annotations
                    .borrow()
                    .pick_with_dpi(point, rect, |center| monitor_dpi_at(&state.screen, center));
                if message == WM_LBUTTONDBLCLK {
                    if let Some(hit) = hit {
                        if state.annotations.borrow().text(hit.index).is_some() {
                            begin_text(hwnd, state, point, rect, Some(hit.index))?;
                            let _ = InvalidateRect(hwnd, None, false);
                            return Ok(LRESULT(0));
                        }
                    }
                }
                if tool.is_some() {
                    if let Some(hit) = hit {
                        begin_object_edit(hwnd, state, hit, point);
                        return Ok(LRESULT(0));
                    }
                }
                if let Some(tool) = tool {
                    state.annotations.borrow_mut().deselect();
                    if crate::toolbar::contains(rect, point) {
                        if tool == Tool::Text {
                            begin_text(hwnd, state, point, rect, None)?;
                        } else if tool != Tool::Select {
                            // A new stroke must never reveal a previous mask mid-fade.
                            state.redaction_fades.borrow_mut().clear();
                            state.annotations.borrow_mut().begin(
                                point,
                                rect,
                                monitor_dpi_at(&state.screen, point),
                            );
                            SetCapture(hwnd);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return Ok(LRESULT(0));
                }
            }
            let mut selection = state.selection.get();
            let dpi_at = |center| monitor_dpi_at(&state.screen, center);
            let hit = selection.hit_test_with_dpi(point, dpi_at);
            if message == WM_LBUTTONDBLCLK && hit == Hit::Move {
                if let Some(rect) = selection.confirmed_rect() {
                    finish(hwnd, state, Some(rect));
                    return Ok(LRESULT(0));
                }
            }
            if hit == Hit::Draw {
                state.annotations.borrow_mut().clear();
                state.redaction_fades.borrow_mut().clear();
            }
            selection.begin_with_window_and_dpi(
                point,
                state.window_targets.at(point),
                state.drag_threshold,
                dpi_at,
            );
            state.selection.set(selection);
            picker::sync(hwnd, state, point)?;
            update_cursor(state, point)?;
            SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
        }
        WM_MOUSEMOVE => {
            // Mouse capture suppresses WM_SETCURSOR during a drag.
            let point = mouse_position(state, lparam)?;
            let inline = state.ocr.borrow().is_some();
            if inline {
                let hovered = toolbar_layout(state)?.and_then(|toolbar| toolbar.hit_test(point));
                let button_changed = state.hovered_button.replace(hovered) != hovered;
                let line_changed = ocr::hover(state, point);
                let dragging = state
                    .ocr
                    .borrow()
                    .as_ref()
                    .and_then(|s| s.document.as_ref())
                    .is_some_and(|doc| doc.is_dragging());
                if dragging {
                    ocr::move_selection(state, point, false);
                }
                update_cursor(state, point)?;
                if button_changed || line_changed || dragging {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return Ok(LRESULT(0));
            }
            if state.annotations.borrow().is_transforming() {
                if let Some(rect) = state.selection.get().confirmed_rect() {
                    state.annotations.borrow_mut().update_transform(point, rect);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return Ok(LRESULT(0));
            }
            if state.annotations.borrow().is_drawing() {
                if let Some(rect) = state.selection.get().confirmed_rect() {
                    state.annotations.borrow_mut().update(point, rect);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                update_cursor(state, point)?;
                return Ok(LRESULT(0));
            }
            let hovered = toolbar_layout(state)?.and_then(|toolbar| toolbar.hit_test(point));
            if state.hovered_button.replace(hovered) != hovered {
                let _ = InvalidateRect(hwnd, None, false);
            }
            let mut selection = state.selection.get();
            if selection.is_dragging() {
                selection.update(point);
                state.selection.set(selection);
                let _ = InvalidateRect(hwnd, None, false);
            } else if selection.preview_window(state.window_targets.at(point)) {
                state.selection.set(selection);
                let _ = InvalidateRect(hwnd, None, false);
            }
            picker::sync(hwnd, state, point)?;
            update_cursor(state, point)?;
        }
        WM_LBUTTONUP if state.pressed_button.get().is_some() => {
            let point = mouse_position(state, lparam)?;
            let pressed = state.pressed_button.replace(None);
            let hovered = toolbar_layout(state)?.and_then(|toolbar| toolbar.hit_test(point));
            state.hovered_button.set(hovered);
            if GetCapture() == hwnd {
                ReleaseCapture()?;
            }
            let _ = InvalidateRect(hwnd, None, false);
            if pressed == hovered {
                if let Some(action) = pressed {
                    perform_action(hwnd, state, action)?;
                }
            }
        }
        WM_LBUTTONUP if state.ocr.borrow().is_some() => {
            let point = mouse_position(state, lparam)?;
            ocr::move_selection(state, point, true);
            if GetCapture() == hwnd {
                ReleaseCapture()?;
            }
            update_cursor(state, point)?;
            let _ = InvalidateRect(hwnd, None, false);
        }
        WM_LBUTTONUP if state.annotations.borrow().is_transforming() => {
            if let Some(rect) = state.selection.get().confirmed_rect() {
                state
                    .annotations
                    .borrow_mut()
                    .end_transform(mouse_position(state, lparam)?, rect);
            }
            if GetCapture() == hwnd {
                ReleaseCapture()?;
            }
            update_cursor(state, mouse_position(state, lparam)?)?;
            let _ = InvalidateRect(hwnd, None, false);
        }
        WM_LBUTTONUP if state.annotations.borrow().is_drawing() => {
            if let Some(rect) = state.selection.get().confirmed_rect() {
                let point = mouse_position(state, lparam)?;
                let committed_redaction = {
                    let mut doc = state.annotations.borrow_mut();
                    let was_redact = doc.is_drawing_redaction();
                    doc.end(point, rect);
                    if was_redact {
                        doc.selected_redaction_index()
                    } else {
                        None
                    }
                };
                if state.animations_enabled {
                    if let Some(index) = committed_redaction {
                        let now = state.animation_start.elapsed().as_secs_f32();
                        state.particle_time.set(now);
                        state.redaction_fades.borrow_mut().push((index, now));
                    }
                }
            }
            if GetCapture() == hwnd {
                ReleaseCapture()?;
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
        WM_LBUTTONUP if state.selection.get().is_dragging() => {
            let point = mouse_position(state, lparam)?;
            let mut selection = state.selection.get();
            selection.end(point);
            state.selection.set(selection);
            picker::sync(hwnd, state, point)?;
            // Commit the edit before releasing capture: WM_CAPTURECHANGED is
            // synchronous and must not cancel a normally completed drag.
            if GetCapture() == hwnd {
                ReleaseCapture()?;
            }
            update_cursor(state, point)?;
            let _ = InvalidateRect(hwnd, None, false);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
            if state.annotations.borrow().is_drawing() {
                state.annotations.borrow_mut().cancel_draft();
                if GetCapture() == hwnd {
                    ReleaseCapture()?;
                }
                let _ = InvalidateRect(hwnd, None, false);
            } else if state.annotations.borrow().selected().is_some() {
                state.annotations.borrow_mut().cancel_transform();
                state.annotations.borrow_mut().deselect();
                if GetCapture() == hwnd {
                    ReleaseCapture()?;
                }
                let _ = InvalidateRect(hwnd, None, false);
            } else if state.annotations.borrow().tool.is_some() {
                state.annotations.borrow_mut().tool = None;
                let _ = update_cursor(state, cursor_position(state)?);
                let _ = InvalidateRect(hwnd, None, false);
            } else {
                finish(hwnd, state, None);
            }
        }
        WM_KEYDOWN | WM_SYSKEYDOWN if wparam.0 == VK_RETURN.0 as usize => {
            commit_text(hwnd, state)?;
            if let Some(rect) = state
                .selection
                .get()
                .confirmed_rect()
                .filter(|_| !state.annotations.borrow().is_drawing())
            {
                finish(hwnd, state, Some(rect));
            }
        }
        WM_KEYDOWN if wparam.0 == 0x5a && GetKeyState(VK_CONTROL.0 as i32) < 0 => {
            state.annotations.borrow_mut().undo();
            state.redaction_fades.borrow_mut().clear();
            if GetCapture() == hwnd {
                ReleaseCapture()?;
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
        WM_KEYDOWN
            if matches!(wparam.0, 0x43 | 0x53)
                && GetKeyState(VK_CONTROL.0 as i32) < 0
                && state.selection.get().confirmed_rect().is_some()
                && !state.annotations.borrow().is_drawing() =>
        {
            let action = if wparam.0 == 0x43 {
                Action::Copy
            } else {
                Action::Save
            };
            perform_action(hwnd, state, action)?;
        }
        WM_KEYDOWN if wparam.0 == VK_DELETE.0 as usize || wparam.0 == VK_BACK.0 as usize => {
            let was_transforming = state.annotations.borrow().is_transforming();
            state.annotations.borrow_mut().delete_selected();
            state.redaction_fades.borrow_mut().clear();
            if was_transforming && GetCapture() == hwnd {
                // ReleaseCapture synchronously sends WM_CAPTURECHANGED.
                ReleaseCapture()?;
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
        WM_KEYDOWN
            if matches!(
                wparam.0 as u16,
                x if x == VK_LEFT.0 || x == VK_RIGHT.0 || x == VK_UP.0 || x == VK_DOWN.0
            ) =>
        {
            if let Some(rect) = state.selection.get().confirmed_rect() {
                let step = if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                    10
                } else {
                    1
                };
                let (dx, dy) = match wparam.0 as u16 {
                    x if x == VK_LEFT.0 => (-step, 0),
                    x if x == VK_RIGHT.0 => (step, 0),
                    x if x == VK_UP.0 => (0, -step),
                    _ => (0, step),
                };
                if state.annotations.borrow_mut().nudge_selected(dx, dy, rect) {
                    state.redaction_fades.borrow_mut().clear();
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
        }
        WM_KEYDOWN
            if GetKeyState(VK_CONTROL.0 as i32) >= 0
                && GetKeyState(VK_MENU.0 as i32) >= 0
                && state.selection.get().confirmed_rect().is_some()
                && !state.annotations.borrow().is_drawing()
                && !state.annotations.borrow().is_transforming() =>
        {
            let shortcut = match wparam.0 {
                0x56 => Some(Action::Select),
                0x52 => Some(Action::Rectangle),
                0x41 => Some(Action::Arrow),
                0x50 => Some(Action::Pen),
                0x54 => Some(Action::Text),
                0x4d => Some(Action::Redact),
                0x4f if state.ocr_client.is_available() => Some(Action::Ocr),
                _ => None,
            };
            if let Some(action) = shortcut {
                perform_action(hwnd, state, action)?;
                let _ = update_cursor(state, cursor_position(state)?);
            }
        }
        WM_KILLFOCUS if IsChild(hwnd, HWND(wparam.0 as *mut _)).as_bool() => {
            picker::hide(hwnd, state);
        }
        WM_KILLFOCUS | WM_CANCELMODE if state.saving.get() => {}
        WM_ACTIVATE if wparam.0 & 0xffff == WA_INACTIVE as usize && !state.saving.get() => {
            finish(hwnd, state, None)
        }
        WM_RBUTTONDOWN | WM_CLOSE | WM_CANCELMODE | WM_KILLFOCUS | WM_DISPLAYCHANGE => {
            finish(hwnd, state, None)
        }
        WM_CAPTURECHANGED if state.ocr.borrow().is_some() => {
            ocr::end_drag(state);
            if state.pressed_button.replace(None).is_some() {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        WM_CAPTURECHANGED
            if state.selection.get().is_dragging()
                || state.annotations.borrow().is_drawing()
                || state.annotations.borrow().is_transforming() =>
        {
            finish(hwnd, state, None)
        }
        WM_CAPTURECHANGED if state.pressed_button.replace(None).is_some() => {
            let _ = InvalidateRect(hwnd, None, false);
        }
        WM_GETMINMAXINFO => {
            // Permit a popup wider/taller than any one physical monitor.
            let limits = &mut *(lparam.0 as *mut MINMAXINFO);
            limits.ptMaxSize = POINT {
                x: state.screen.width,
                y: state.screen.height,
            };
            limits.ptMaxTrackSize = limits.ptMaxSize;
        }
        // The window covers the entire physical virtual desktop. Moving its
        // origin between monitors must not apply a per-monitor suggested size.
        WM_DPICHANGED => {}
        WM_DESTROY => state.done.set(true),
        _ => return Ok(DefWindowProcW(hwnd, message, wparam, lparam)),
    }
    Ok(LRESULT(0))
}

unsafe fn finish(hwnd: HWND, state: &State, selection: Option<RECT>) {
    if state.done.replace(true) {
        return;
    }
    state.result.set(selection);
    if state.animating.replace(false) {
        let _ = KillTimer(hwnd, PARTICLE_TIMER);
    }
    ocr::stop(hwnd, state);
    state.pressed_button.set(None);
    let input = state.text_input.borrow_mut().take();
    drop(input);
    let mut editor = state.selection.get();
    editor.stop_drag();
    state.selection.set(editor);
    if GetCapture() == hwnd {
        let _ = ReleaseCapture();
    }
    let _ = DestroyWindow(hwnd);
    // Destruction may happen inside a synchronous callback while GetMessage
    // is waiting. Wake it so the modal loop can observe done immediately.
    let _ = PostThreadMessageW(GetCurrentThreadId(), WM_NULL, WPARAM(0), LPARAM(0));
}

fn cursor_position(state: &State) -> Result<POINT> {
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point)?;
    }
    // Use full 32-bit screen coordinates instead of the signed 16-bit mouse
    // lParam, including very wide virtual desktops and negative monitor origins.
    Ok(POINT {
        x: point
            .x
            .saturating_sub(state.screen.x)
            .clamp(0, state.screen.width),
        y: point
            .y
            .saturating_sub(state.screen.y)
            .clamp(0, state.screen.height),
    })
}

fn mouse_position(state: &State, lparam: LPARAM) -> Result<POINT> {
    // Use the event's position so rapid motion cannot turn a click into a drag
    // by reading a newer cursor position. Large desktops retain 32-bit support.
    if state.screen.width > i16::MAX as i32 || state.screen.height > i16::MAX as i32 {
        return cursor_position(state);
    }
    Ok(POINT {
        x: (lparam.0 as u16 as i16 as i32).clamp(0, state.screen.width),
        y: ((lparam.0 >> 16) as u16 as i16 as i32).clamp(0, state.screen.height),
    })
}

fn is_action_disabled(action: Action, doc: &Document, ocr: Option<&ocr::Session>) -> bool {
    if matches!(action, Action::OcrCopyText | Action::OcrSelectAll) {
        return ocr.is_none_or(|s| s.text_copy_disabled());
    }
    if ocr.is_some() && action == Action::Undo {
        return true;
    }
    (action == Action::Undo && !doc.can_undo()) || (action == Action::Clear && !doc.has_marks())
}

unsafe fn update_cursor(state: &State, point: POINT) -> Result<()> {
    let doc = state.annotations.borrow();
    if let Some(toolbar) = toolbar_layout(state)? {
        if toolbar.contains(point) {
            let enabled = toolbar.hit_test(point).is_some_and(|action| {
                !is_action_disabled(action, &doc, state.ocr.borrow().as_ref())
            });
            SetCursor(if enabled {
                state.cursors.hand
            } else {
                state.cursors.arrow
            });
            return Ok(());
        }
    }
    if state.ocr.borrow().is_some() {
        SetCursor(if ocr::text_cursor(state, point) {
            state.cursors.ibeam
        } else {
            state.cursors.arrow
        });
        return Ok(());
    }
    if let Some(tool) = doc.tool {
        let clip = state.selection.get().confirmed_rect();
        let hit = clip.and_then(|rect| {
            doc.pick_with_dpi(point, rect, |center| monitor_dpi_at(&state.screen, center))
        });
        let inside = clip.is_some_and(|rect| crate::toolbar::contains(rect, point));
        SetCursor(if let Some(hit) = hit {
            state.cursors.for_hit(hit.cursor(), state, point)
        } else if !inside || tool == Tool::Select {
            state.cursors.arrow
        } else if tool == Tool::Text {
            state.cursors.ibeam
        } else {
            state.cursors.draw.at(state, point)
        });
        return Ok(());
    }
    SetCursor(
        state.cursors.for_hit(
            state
                .selection
                .get()
                .cursor_hit_with_dpi(point, |center| monitor_dpi_at(&state.screen, center)),
            state,
            point,
        ),
    );
    Ok(())
}

fn toolbar_layout(state: &State) -> Result<Option<Toolbar>> {
    state
        .selection
        .get()
        .confirmed_rect()
        .map(|selection| {
            let monitor = monitor_at(
                &state.screen,
                POINT {
                    x: selection.right - 1,
                    y: selection.bottom - 1,
                },
            )?;
            let ocr_active = state.ocr.borrow().is_some();
            let doc = state.annotations.borrow();
            Ok(Toolbar::with_config(
                selection,
                monitor.bounds,
                monitor.dpi,
                ToolbarConfig {
                    annotation_options: !ocr_active
                        && doc.tool.is_some()
                        && !doc.is_redaction_active(),
                    ocr_available: state.ocr_client.is_available(),
                    ocr_active,
                },
            ))
        })
        .transpose()
}

unsafe fn perform_action(hwnd: HWND, state: &State, action: Action) -> Result<()> {
    if action == Action::Cancel {
        finish(hwnd, state, None);
        return Ok(());
    }
    let Some(rect) = state.selection.get().confirmed_rect() else {
        return Ok(());
    };
    commit_text(hwnd, state)?;
    if action == Action::Ocr {
        return ocr::toggle(hwnd, state);
    }
    if action == Action::OcrCopyText {
        return ocr::copy(hwnd, state);
    }
    if action == Action::OcrSelectAll {
        ocr::select_all(hwnd, state);
        return Ok(());
    }
    if state.ocr.borrow().is_some() {
        ocr::stop(hwnd, state);
    }
    if let Some(tool) = action.tool() {
        let mut doc = state.annotations.borrow_mut();
        doc.deselect();
        doc.tool = if doc.tool == Some(tool) {
            None
        } else {
            Some(tool)
        };
    } else {
        match action {
            Action::Undo => {
                state.annotations.borrow_mut().undo();
                state.redaction_fades.borrow_mut().clear();
            }
            Action::Clear => {
                state.annotations.borrow_mut().clear();
                state.redaction_fades.borrow_mut().clear();
            }
            Action::Color(color) => state.annotations.borrow_mut().set_color(color),
            Action::Weight(weight) => state.annotations.borrow_mut().set_weight(weight),
            _ => {}
        }
    }
    if action.tool().is_some()
        || matches!(
            action,
            Action::Undo | Action::Clear | Action::Color(_) | Action::Weight(_)
        )
    {
        let refreshed = cursor_position(state).ok().and_then(|point| {
            toolbar_layout(state)
                .ok()
                .flatten()
                .and_then(|toolbar| toolbar.hit_test(point))
        });
        state.hovered_button.set(refreshed);
        let _ = InvalidateRect(hwnd, None, false);
        return Ok(());
    }
    if action == Action::Copy {
        finish(hwnd, state, Some(rect));
        return Ok(());
    }
    if action == Action::Pin {
        *state.target.borrow_mut() = OutputTarget::Pin;
        finish(hwnd, state, Some(rect));
        return Ok(());
    }
    // The dialog disables its owner and sends focus/cancel notifications. Keep
    // the frozen selection alive until the modal dialog has returned.
    picker::hide(hwnd, state);
    state.saving.set(true);
    let guard = SaveDialogGuard(&state.saving);
    let path = crate::save::choose_path(hwnd);
    drop(guard);
    if state.done.get() {
        return Ok(());
    }
    if let Some(path) = path? {
        *state.target.borrow_mut() = OutputTarget::Save(path);
        finish(hwnd, state, Some(rect));
    } else {
        state.hovered_button.set(None);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }
    Ok(())
}

fn argb_colorref(color: u32) -> COLORREF {
    theme::rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

fn screen_backdrop(screen: &CapturedScreen) -> annotation::Backdrop<'_> {
    annotation::Backdrop {
        width: screen.width,
        height: screen.height,
        pixels: &screen.pixels,
    }
}

fn draw_annotations(dc: HDC, state: &State, rect: RECT) -> Result<()> {
    let doc = state.annotations.borrow();
    let inline = state.ocr.borrow().is_some();
    if !doc.has_marks() || (inline && !doc.has_redactions()) {
        state.annotation_surface.borrow_mut().take();
        return Ok(());
    }
    let revision = doc.revision();
    let rebuild = state
        .annotation_surface
        .borrow()
        .as_ref()
        .is_none_or(|surface| {
            surface.rect != rect || surface.revision != revision || surface.inline != inline
        });
    if rebuild {
        let seconds = if state.animations_enabled && !inline && doc.has_redactions() {
            let elapsed = state.animation_start.elapsed().as_secs_f32();
            state.particle_time.set(elapsed);
            elapsed
        } else {
            state.particle_time.get()
        };
        let fades = {
            let mut list = state.redaction_fades.borrow_mut();
            list.retain(|&(_, start)| seconds - start < annotation::FADE_IN_SECONDS);
            list.clone()
        };
        let mut image = state.screen.crop(rect)?;
        // A surface belongs to this frozen screen. The background samples
        // are reusable only while the crop and committed masks stay put.
        let previous = state
            .annotation_surface
            .borrow_mut()
            .take()
            .filter(|s| !inline && !s.inline && s.rect == rect)
            .map(|s| s.masks);
        let masks = state.renderer.render_preview(
            &mut image,
            POINT {
                x: rect.left,
                y: rect.top,
            },
            &doc,
            seconds,
            inline,
            annotation::PreviewOptions {
                backdrop: Some(screen_backdrop(&state.screen)),
                fades: &fades,
                allow_blur_preview: !inline,
                previous,
            },
        )?;
        let (bitmap, bits) = Bitmap::new(image.width, image.height)?;
        unsafe {
            std::ptr::copy_nonoverlapping(image.pixels.as_ptr(), bits.as_ptr(), image.pixels.len());
        }
        state.annotation_surface.replace(Some(AnnotationSurface {
            rect,
            revision,
            inline,
            masks,
            next_frame: Cell::new(Instant::now()),
            bits,
            bitmap,
        }));
    }
    if let Some(surface) = state.annotation_surface.borrow().as_ref() {
        let mut memory = MemoryDc::new()?;
        let image = memory.select(&surface.bitmap)?;
        unsafe {
            BitBlt(
                dc,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                image.dc(),
                0,
                0,
                SRCCOPY,
            )?;
        }
    }
    Ok(())
}

fn draw_object_selection(dc: HDC, state: &State, clip: RECT) -> Result<()> {
    let doc = state.annotations.borrow();
    if let Some(frame) = doc.draft_redaction_frame(clip) {
        let saved = unsafe { SaveDC(dc) };
        if saved == 0 {
            return Err(Error::from_win32());
        }
        let _restore = SavedDc { dc, saved };
        unsafe {
            let pal = theme::palette();
            IntersectClipRect(dc, clip.left, clip.top, clip.right, clip.bottom);
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            SetDCBrushColor(dc, pal.accent.colorref());
            let frame = RECT {
                left: frame.left,
                top: frame.top,
                right: frame.right.max(frame.left + 1),
                bottom: frame.bottom.max(frame.top + 1),
            };
            let _ = FrameRect(dc, &frame, brush);
        }
        return Ok(());
    }
    let Some(bounds) = doc.selected_frame(clip) else {
        return Ok(());
    };
    let handles = doc.selected_handles_in(clip);
    let saved = unsafe { SaveDC(dc) };
    if saved == 0 {
        return Err(Error::from_win32());
    }
    let _restore = SavedDc { dc, saved };
    unsafe {
        let pal = theme::palette();
        IntersectClipRect(dc, clip.left, clip.top, clip.right, clip.bottom);
        if handles.len() > 2 {
            // Crisp 1px brand-accent selection outline matching main crop frame.
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            SetDCBrushColor(dc, pal.accent.colorref());
            let frame = RECT {
                left: bounds.left,
                top: bounds.top,
                right: bounds.right.max(bounds.left + 1),
                bottom: bounds.bottom.max(bounds.top + 1),
            };
            let _ = FrameRect(dc, &frame, brush);
        }
        for (point, _) in handles {
            theme::draw_handle_sized(
                dc,
                point,
                monitor_dpi_at(&state.screen, point),
                0.85,
                state.screen.width,
                state.screen.height,
            )?;
        }
    }
    Ok(())
}

fn begin_object_edit(hwnd: HWND, state: &State, hit: ObjectHit, point: POINT) {
    // A creation fade belongs to the original stroke, never to a later
    // move or resize that changes which pixels overlap.
    state.redaction_fades.borrow_mut().clear();
    state.annotations.borrow_mut().begin_transform(hit, point);
    unsafe {
        SetCapture(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }
}

fn begin_text(
    hwnd: HWND,
    state: &State,
    point: POINT,
    rect: RECT,
    index: Option<usize>,
) -> Result<()> {
    let (point, text, style) = if let Some(index) = index {
        let text = state.annotations.borrow().text(index).expect("text object");
        state.annotations.borrow_mut().begin_text_edit(index);
        text
    } else {
        (
            point,
            String::new(),
            Style {
                dpi: monitor_dpi_at(&state.screen, point),
                ..state.annotations.borrow().style
            },
        )
    };
    // Match GDI+ FontStyleRegular (FW_NORMAL) so committed text never jumps in weight.
    let font = TooltipFont::with_size_weight(96, style.font_pixels(), FW_NORMAL)?;
    let logical_point = point;
    let point = POINT {
        x: point.x.clamp(rect.left, rect.right - 1),
        y: point.y.clamp(rect.top, rect.bottom - 1),
    };
    let metrics = text_editor::measure(font.handle, &text)?;
    let bounds = text_editor::bounds(rect, point, &metrics, style.font_pixels(), style.dpi);
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    let background_bounds = text_background_bounds(bounds, None, rect, style.dpi);
    let (background_bitmap, background) = make_text_background(state, background_bounds)?;
    let window = Window(unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            &HSTRING::from(&text),
            WS_CHILD
                | WINDOW_STYLE(
                    (ES_MULTILINE | ES_AUTOVSCROLL | ES_AUTOHSCROLL | ES_WANTRETURN) as u32,
                ),
            point.x,
            point.y,
            width,
            height,
            hwnd,
            HMENU(1001usize as *mut _),
            None,
            None,
        )?
    });
    unsafe {
        SetWindowSubclass(window.0, Some(text_edit_proc), 1, 0).ok()?;
        SendMessageW(
            window.0,
            WM_SETFONT,
            WPARAM(font.handle.0 as usize),
            LPARAM(1),
        );
        SendMessageW(window.0, EM_LIMITTEXT, WPARAM(8192), LPARAM(0));
        SendMessageW(
            window.0,
            EM_SETMARGINS,
            WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize),
            LPARAM((style.font_pixels() / 6) as isize),
        );
    }
    let edit = window.0;
    state.text_input.replace(Some(TextInput {
        window,
        _font: font,
        point: logical_point,
        bounds,
        clip: rect,
        style,
        index,
        background,
        background_bounds,
        _background_bitmap: background_bitmap,
    }));
    unsafe {
        let _ = ShowWindow(edit, SW_SHOWNA);
        let _ = SetFocus(edit);
        if index.is_some() {
            SendMessageW(
                edit,
                windows::Win32::UI::Controls::EM_SETSEL,
                WPARAM(0),
                LPARAM(-1),
            );
        }
    }
    Ok(())
}

fn text_background_bounds(bounds: RECT, previous: Option<RECT>, clip: RECT, dpi: i32) -> RECT {
    // Keep a little spare capacity and reuse it when deleting text. Only the
    // window follows the exact content size; the background is never stretched.
    let step = (32 * dpi.clamp(96, 768) / 96).max(1);
    let previous = previous.unwrap_or(bounds);
    let width =
        ((bounds.right - bounds.left).max(previous.right - previous.left) + step - 1) / step * step;
    let height =
        ((bounds.bottom - bounds.top).max(previous.bottom - previous.top) + step - 1) / step * step;
    RECT {
        left: bounds.left,
        top: bounds.top,
        right: bounds.left + width.min(clip.right - bounds.left),
        bottom: bounds.top + height.min(clip.bottom - bounds.top),
    }
}

fn make_text_background(state: &State, bounds: RECT) -> Result<(Bitmap, BackgroundBrush)> {
    let mut image = state.screen.crop(bounds)?;
    state.renderer.render_with_backdrop(
        &mut image,
        POINT {
            x: bounds.left,
            y: bounds.top,
        },
        &state.annotations.borrow(),
        state.particle_time.get(),
        false,
        Some(screen_backdrop(&state.screen)),
    )?;
    let (bitmap, bits) = Bitmap::new(image.width, image.height)?;
    unsafe {
        std::ptr::copy_nonoverlapping(image.pixels.as_ptr(), bits.as_ptr(), image.pixels.len());
    }
    let brush = BackgroundBrush(unsafe { CreatePatternBrush(bitmap.handle()) });
    if brush.0.is_invalid() {
        return Err(Error::from_win32());
    }
    Ok((bitmap, brush))
}

fn resize_text_input(hwnd: HWND, state: &State) -> Result<()> {
    if state.resizing_text.replace(true) {
        return Ok(());
    }
    struct ResizeGuard<'a>(&'a Cell<bool>);
    impl Drop for ResizeGuard<'_> {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }
    let _guard = ResizeGuard(&state.resizing_text);
    let input = state.text_input.borrow().as_ref().map(|input| {
        (
            input.window.0,
            input._font.handle,
            input.style,
            input.bounds,
            input.clip,
            input.background_bounds,
        )
    });
    let Some((edit, font, style, old, clip, capacity)) = input else {
        return Ok(());
    };
    let mut text = vec![0u16; unsafe { GetWindowTextLengthW(edit) }.max(0) as usize + 1];
    let used = unsafe { GetWindowTextW(edit, &mut text) }.max(0) as usize;
    let text = String::from_utf16_lossy(&text[..used]);
    let metrics = text_editor::measure(font, &text)?;
    let bounds = text_editor::bounds(
        clip,
        POINT {
            x: old.left,
            y: old.top,
        },
        &metrics,
        style.font_pixels(),
        style.dpi,
    );
    if bounds == old {
        restore_text_scroll(edit, &metrics, bounds, style);
        return Ok(());
    }
    let capacity_grew = bounds.right > capacity.right || bounds.bottom > capacity.bottom;
    let new_capacity = text_background_bounds(bounds, Some(capacity), clip, style.dpi);
    let replacement = if capacity_grew {
        Some(make_text_background(state, new_capacity)?)
    } else {
        None
    };
    let retired = {
        let mut input = state.text_input.borrow_mut();
        let Some(input) = input.as_mut().filter(|input| input.window.0 == edit) else {
            return Ok(());
        };
        input.bounds = bounds;
        replacement.map(|(bitmap, brush)| {
            input.background_bounds = new_capacity;
            (
                std::mem::replace(&mut input.background, brush),
                std::mem::replace(&mut input._background_bitmap, bitmap),
            )
        })
    };
    unsafe {
        SetWindowPos(
            edit,
            None,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
        restore_text_scroll(edit, &metrics, bounds, style);
        let dirty = RECT {
            left: old.left.min(bounds.left) - 1,
            top: old.top.min(bounds.top) - 1,
            right: old.right.max(bounds.right) + 1,
            bottom: old.bottom.max(bounds.bottom) + 1,
        };
        let _ = InvalidateRect(hwnd, Some(&dirty), false);
        let _ = InvalidateRect(edit, None, true);
    }
    drop(retired);
    Ok(())
}

fn restore_text_scroll(edit: HWND, metrics: &text_editor::Metrics, bounds: RECT, style: Style) {
    let fits_x = metrics.width + style.font_pixels() / 6 <= bounds.right - bounds.left;
    let fits_y = metrics.line_height.saturating_mul(metrics.lines) <= bounds.bottom - bounds.top;
    if (!fits_x && !fits_y) || is_ime_composing(edit) {
        return;
    }
    unsafe {
        SendMessageW(
            edit,
            EM_LINESCROLL,
            WPARAM(if fits_x { -32767isize as usize } else { 0 }),
            LPARAM(if fits_y { -32767 } else { 0 }),
        );
        SendMessageW(edit, EM_SCROLLCARET, WPARAM(0), LPARAM(0));
    }
}

fn commit_text(hwnd: HWND, state: &State) -> Result<()> {
    let input = state.text_input.borrow_mut().take();
    if let Some(input) = input {
        let length = unsafe { GetWindowTextLengthW(input.window.0) }.max(0) as usize;
        let mut text = vec![0u16; length + 1];
        let used = unsafe { GetWindowTextW(input.window.0, &mut text) }.max(0) as usize;
        state.annotations.borrow_mut().finish_text_edit(
            input.index,
            input.point,
            String::from_utf16_lossy(&text[..used]),
            input.style,
        );
        drop(input);
        unsafe {
            let _ = SetFocus(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
    Ok(())
}

fn handle_text_key(hwnd: HWND, state: &State, message: &MSG) -> Result<bool> {
    let edit = state
        .text_input
        .borrow()
        .as_ref()
        .map(|input| input.window.0);
    if edit != Some(message.hwnd) || message.message != WM_KEYDOWN {
        return Ok(false);
    }
    let key = message.wParam.0;
    // Let the native EDIT/IME finish an active composition before handling Enter.
    if is_ime_composing(message.hwnd) {
        return Ok(false);
    }
    if key == VK_ESCAPE.0 as usize {
        let input = state.text_input.borrow_mut().take();
        state.annotations.borrow_mut().cancel_text_edit();
        drop(input);
        unsafe {
            let _ = SetFocus(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
        }
        return Ok(true);
    }
    if key == VK_RETURN.0 as usize && unsafe { GetKeyState(VK_SHIFT.0 as i32) } >= 0 {
        commit_text(hwnd, state)?;
        return Ok(true);
    }
    Ok(false)
}

fn is_ime_composing(edit: HWND) -> bool {
    unsafe {
        let context = ImmGetContext(edit);
        if context.0.is_null() {
            false
        } else {
            let active = ImmGetCompositionStringW(context, GCS_COMPSTR, None, 0) > 0;
            let _ = ImmReleaseContext(edit, context);
            active
        }
    }
}

unsafe extern "system" fn text_edit_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(text_edit_proc), 1);
    }
    let result = DefSubclassProc(hwnd, message, wparam, lparam);
    // A native EDIT can scroll existing pixels while moving the caret. Repaint
    // its frozen background afterward, so typing/deleting never leaves ghosts.
    if matches!(
        message,
        WM_CHAR
            | WM_KEYDOWN
            | WM_IME_COMPOSITION
            | WM_HSCROLL
            | WM_VSCROLL
            | WM_SETTEXT
            | WM_PASTE
            | WM_CUT
            | WM_CLEAR
            | WM_UNDO
            | EM_UNDO
    ) && IsWindow(hwnd).as_bool()
    {
        if let Ok(parent) = GetParent(hwnd) {
            SendMessageW(
                parent,
                TEXT_RESIZE_MESSAGE,
                WPARAM(hwnd.0 as usize),
                LPARAM(0),
            );
        }
        let _ = InvalidateRect(hwnd, None, true);
    }
    result
}

struct SaveDialogGuard<'a>(&'a Cell<bool>);
impl Drop for SaveDialogGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

fn paint_frame(paint: &Paint, state: &State) -> Result<()> {
    let mut buffer_dc = MemoryDc::new()?;
    let mut dark_dc = MemoryDc::new()?;
    let mut original_dc = MemoryDc::new()?;
    let buffer = buffer_dc.select(&state.buffer)?;
    let dark = dark_dc.select(&state.dimmed)?;
    let original = original_dc.select(&state.screen.bitmap)?;
    let width = state.screen.width;
    let height = state.screen.height;
    unsafe {
        // Timer paints only need the masked regions, even on a multi-monitor desktop.
        let dirty = paint.info.rcPaint;
        IntersectClipRect(
            buffer.dc(),
            dirty.left,
            dirty.top,
            dirty.right,
            dirty.bottom,
        );
        BitBlt(buffer.dc(), 0, 0, width, height, dark.dc(), 0, 0, SRCCOPY)?;
        let selection = state.selection.get();
        if let Some(rect) = selection.rect() {
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            if w > 0 && h > 0 {
                BitBlt(
                    buffer.dc(),
                    rect.left,
                    rect.top,
                    w,
                    h,
                    original.dc(),
                    rect.left,
                    rect.top,
                    SRCCOPY,
                )?;
                let inline = state.ocr.borrow().is_some();
                draw_annotations(buffer.dc(), state, rect)?;
                if inline {
                    ocr::draw(buffer.dc(), state)?;
                }
                if let Some(input) = state.text_input.borrow().as_ref() {
                    // Draw a subtle 1px accent focus frame outside the active
                    // EDIT bounds without touching the editor's own pixels.
                    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
                    SetDCBrushColor(buffer.dc(), theme::palette().accent.colorref());
                    let frame = RECT {
                        left: (input.bounds.left - 1).max(rect.left),
                        top: (input.bounds.top - 1).max(rect.top),
                        right: (input.bounds.right + 1).min(rect.right),
                        bottom: (input.bounds.bottom + 1).min(rect.bottom),
                    };
                    if frame.right > frame.left && frame.bottom > frame.top {
                        let _ = FrameRect(buffer.dc(), &frame, brush);
                    }
                } else {
                    draw_object_selection(buffer.dc(), state, rect)?;
                }
                // DC_BRUSH is a stock object, never owned or deleted by us.
                let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
                let selection_dpi = monitor_dpi_at(
                    &state.screen,
                    POINT {
                        x: rect.left + (rect.right - rect.left) / 2,
                        y: rect.top + (rect.bottom - rect.top) / 2,
                    },
                );
                let border_width = (2 * selection_dpi / 96).max(2);
                SetDCBrushColor(buffer.dc(), theme::palette().accent.colorref());
                for inset in 0..border_width {
                    let border = RECT {
                        left: rect.left + inset,
                        top: rect.top + inset,
                        right: rect.right - inset,
                        bottom: rect.bottom - inset,
                    };
                    if border.right <= border.left || border.bottom <= border.top {
                        break;
                    }
                    if FrameRect(buffer.dc(), &border, brush) == 0 {
                        return Err(Error::from_win32());
                    }
                }
                if selection.show_handles() && state.annotations.borrow().tool.is_none() && !inline
                {
                    for point in handle_points(rect) {
                        theme::draw_handle(
                            buffer.dc(),
                            point,
                            monitor_dpi_at(&state.screen, point),
                            width,
                            height,
                        )?;
                    }
                }
                let toolbar = toolbar_layout(state)?;
                let mut toolbar_area = None;
                if let Some(toolbar) = &toolbar {
                    let occupied = state.with_tooltip_font(toolbar.dpi, |font| {
                        draw_toolbar_state_with_ocr(
                            buffer.dc(),
                            toolbar,
                            font,
                            state.hovered_button.get(),
                            state.pressed_button.get(),
                            &state.annotations.borrow(),
                            state.ocr.borrow().as_ref(),
                        )
                    })?;
                    toolbar_area = Some(occupied);
                }
                let hud_monitor = monitor_at(
                    &state.screen,
                    POINT {
                        x: rect.left,
                        y: rect.top,
                    },
                )?;
                state.with_tooltip_font(hud_monitor.dpi, |font| {
                    draw_dimensions_in_bounds(
                        buffer.dc(),
                        rect,
                        hud_monitor.bounds,
                        font,
                        toolbar_area,
                    )
                })?;
            }
        }
        picker::paint(buffer.dc(), state)?;
        // Only this final blit touches the window DC; erase is suppressed.
        let rect = paint.info.rcPaint;
        if rect.right > rect.left && rect.bottom > rect.top {
            BitBlt(
                paint.dc,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                buffer.dc(),
                rect.left,
                rect.top,
                SRCCOPY,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
fn draw_dimensions(
    dc: HDC,
    selection: RECT,
    screen: &CapturedScreen,
    font: &TooltipFont,
    avoid: Option<RECT>,
) -> Result<()> {
    let bounds = monitor_at(
        screen,
        POINT {
            x: selection.left,
            y: selection.top,
        },
    )?
    .bounds;
    draw_dimensions_in_bounds(dc, selection, bounds, font, avoid)
}

fn draw_dimensions_in_bounds(
    dc: HDC,
    selection: RECT,
    bounds: RECT,
    font: &TooltipFont,
    avoid: Option<RECT>,
) -> Result<()> {
    // Restore the font, colors and background mode even if drawing fails.
    let saved = unsafe { SaveDC(dc) };
    if saved == 0 {
        return Err(Error::from_win32());
    }
    let _restore = SavedDc { dc, saved };
    let previous = unsafe { SelectObject(dc, font.handle) };
    if previous.is_invalid() || previous.0 as isize == -1 {
        return Err(Error::from_win32());
    }
    let mut numbers: Vec<u16> = format!(
        "{} × {}",
        selection.right - selection.left,
        selection.bottom - selection.top
    )
    .encode_utf16()
    .collect();
    let mut unit: Vec<u16> = " px".encode_utf16().collect();
    let mut numbers_extent = SIZE::default();
    let mut unit_extent = SIZE::default();
    unsafe {
        GetTextExtentPoint32W(dc, &numbers, &mut numbers_extent).ok()?;
        GetTextExtentPoint32W(dc, &unit, &mut unit_extent).ok()?;
    }

    let padding_x = font.scaled(9);
    let padding_y = font.scaled(4);
    let gap = font.scaled(8);
    let total_text_w = numbers_extent.cx + unit_extent.cx;
    let width = (total_text_w + padding_x * 2).min(bounds.right - bounds.left);
    let height =
        (numbers_extent.cy.max(unit_extent.cy) + padding_y * 2).min(bounds.bottom - bounds.top);
    let left = selection.left.clamp(bounds.left, bounds.right - width);
    let mut top = (if selection.top - gap - height >= bounds.top {
        selection.top - gap - height
    } else if selection.bottom + gap + height <= bounds.bottom {
        selection.bottom + gap
    } else {
        selection.top + gap
    })
    .clamp(bounds.top, bounds.bottom - height);
    if let Some(avoid) = avoid {
        if left < avoid.right
            && left + width > avoid.left
            && top < avoid.bottom
            && top + height > avoid.top
        {
            top = if avoid.top - gap - height >= bounds.top {
                avoid.top - gap - height
            } else {
                (avoid.bottom + gap).clamp(bounds.top, bounds.bottom - height)
            };
        }
    }
    let rect = RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    if !panel_visible(dc, rect, font) {
        return Ok(());
    }
    unsafe {
        let pal = theme::palette();
        theme::draw_panel(
            dc,
            rect,
            font.scaled(6) as f32,
            font.dpi,
            PanelStyle {
                fill: pal.surface,
                border: Some(pal.border),
                top_highlight: true,
                shadow: true,
            },
        )?;
        SetBkMode(dc, TRANSPARENT);
        let content_right = rect.right - padding_x;
        let numbers_right = (rect.left + padding_x + numbers_extent.cx).min(content_right);
        let mut numbers_rect = RECT {
            left: rect.left + padding_x,
            top: rect.top,
            right: numbers_right,
            bottom: rect.bottom,
        };
        SetTextColor(dc, pal.text_primary.colorref());
        if DrawTextW(
            dc,
            &mut numbers,
            &mut numbers_rect,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
        ) == 0
        {
            return Err(Error::from_win32());
        }
        if numbers_right < content_right {
            let mut unit_rect = RECT {
                left: numbers_right,
                top: rect.top,
                right: content_right,
                bottom: rect.bottom,
            };
            SetTextColor(dc, pal.text_muted.colorref());
            if DrawTextW(
                dc,
                &mut unit,
                &mut unit_rect,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            ) == 0
            {
                return Err(Error::from_win32());
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct MonitorContext {
    bounds: RECT,
    dpi: i32,
}

fn monitor_dpi(monitor: HMONITOR) -> i32 {
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    let raw = if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        .is_ok()
        && dpi_x >= 96
    {
        dpi_x
    } else {
        unsafe { GetDpiForSystem() }
    };
    raw.clamp(96, 768) as i32
}

fn monitor_dpi_at(screen: &CapturedScreen, point: POINT) -> i32 {
    let monitor = unsafe {
        MonitorFromPoint(
            POINT {
                x: screen.x + point.x,
                y: screen.y + point.y,
            },
            MONITOR_DEFAULTTONEAREST,
        )
    };
    monitor_dpi(monitor)
}

fn monitor_at(screen: &CapturedScreen, point: POINT) -> Result<MonitorContext> {
    let monitor = unsafe {
        MonitorFromPoint(
            POINT {
                x: screen.x + point.x,
                y: screen.y + point.y,
            },
            MONITOR_DEFAULTTONEAREST,
        )
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetMonitorInfoW(monitor, &mut info).ok()?;
    }
    let bounds = RECT {
        left: (info.rcMonitor.left - screen.x).max(0),
        top: (info.rcMonitor.top - screen.y).max(0),
        right: (info.rcMonitor.right - screen.x).min(screen.width),
        bottom: (info.rcMonitor.bottom - screen.y).min(screen.height),
    };
    let bounds = if bounds.right > bounds.left && bounds.bottom > bounds.top {
        bounds
    } else {
        RECT {
            left: 0,
            top: 0,
            right: screen.width,
            bottom: screen.height,
        }
    };
    Ok(MonitorContext {
        bounds,
        dpi: monitor_dpi(monitor),
    })
}

fn snapshot_monitors(screen: &CapturedScreen) -> Vec<RECT> {
    struct Collector<'a> {
        screen: &'a CapturedScreen,
        rects: Vec<RECT>,
    }
    unsafe extern "system" fn collect(
        _monitor: HMONITOR,
        _dc: HDC,
        rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        if let Some(rc) = rect.as_ref() {
            let state = &mut *(data.0 as *mut Collector<'_>);
            let local = RECT {
                left: (rc.left - state.screen.x).max(0),
                top: (rc.top - state.screen.y).max(0),
                right: (rc.right - state.screen.x).min(state.screen.width),
                bottom: (rc.bottom - state.screen.y).min(state.screen.height),
            };
            if local.right > local.left && local.bottom > local.top {
                state.rects.push(local);
            }
        }
        BOOL(1)
    }
    let mut collector = Collector {
        screen,
        rects: Vec::new(),
    };
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM((&mut collector as *mut Collector<'_>) as isize),
        );
    }
    if collector.rects.is_empty() {
        collector.rects.push(RECT {
            left: 0,
            top: 0,
            right: screen.width,
            bottom: screen.height,
        });
    }
    collector.rects
}

fn dimensions_avoid_rect(state: &State) -> Result<Option<RECT>> {
    let Some(selection) = state.selection.get().rect() else {
        return Ok(None);
    };
    let w = selection.right - selection.left;
    let h = selection.bottom - selection.top;
    if w <= 0 || h <= 0 {
        return Ok(None);
    }
    let monitor = monitor_at(
        &state.screen,
        POINT {
            x: selection.left,
            y: selection.top,
        },
    )?;
    let bounds = monitor.bounds;
    let dpi = monitor.dpi;
    let digits = w.to_string().len() + h.to_string().len();
    let width = (((digits as i32 * 7 + 52) * dpi) / 96).min(bounds.right - bounds.left);
    let height = ((27 * dpi) / 96).min(bounds.bottom - bounds.top);
    let gap = (8 * dpi) / 96;
    let left = selection.left.clamp(bounds.left, bounds.right - width);
    let top = (if selection.top - gap - height >= bounds.top {
        selection.top - gap - height
    } else if selection.bottom + gap + height <= bounds.bottom {
        selection.bottom + gap
    } else {
        selection.top + gap
    })
    .clamp(bounds.top, bounds.bottom - height);
    Ok(Some(RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }))
}

#[cfg(test)]
fn draw_toolbar_state(
    dc: HDC,
    toolbar: &Toolbar,
    font: &TooltipFont,
    hovered: Option<Action>,
    pressed: Option<Action>,
    document: &Document,
) -> Result<RECT> {
    draw_toolbar_state_with_ocr(dc, toolbar, font, hovered, pressed, document, None)
}
// Skip the offscreen panel and icon compositing during particle-only repaints.
// Include the shadow in the test so a moving mask under it still looks correct.
fn panel_visible(dc: HDC, mut rect: RECT, font: &TooltipFont) -> bool {
    let pad = font.scaled(14);
    rect.left -= pad;
    rect.top -= pad;
    rect.right += pad;
    rect.bottom += pad;
    unsafe { RectVisible(dc, &rect).as_bool() }
}

fn system_animations_enabled() -> bool {
    let mut enabled: i32 = 1;
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    result.is_err() || enabled != 0
}

fn toolbar_hint_label(action: Action, ocr: Option<&ocr::Session>) -> &'static str {
    if let Some(session) = ocr {
        match action {
            Action::Ocr => crate::i18n::tool_ocr_back(),
            Action::Copy => crate::i18n::tool_copy_plain(),
            Action::Cancel => crate::i18n::tool_cancel_plain(),
            Action::OcrCopyText => {
                if session.has_selection() {
                    crate::i18n::ocr_copy_selected_tip()
                } else {
                    crate::i18n::ocr_copy_all_tip()
                }
            }
            _ => action.label(),
        }
    } else {
        action.label()
    }
}

fn draw_toolbar_state_with_ocr(
    dc: HDC,
    toolbar: &Toolbar,
    font: &TooltipFont,
    hovered: Option<Action>,
    pressed: Option<Action>,
    document: &Document,
    ocr: Option<&ocr::Session>,
) -> Result<RECT> {
    let toolbar_visible = panel_visible(dc, toolbar.bounds, font);
    let hint_action = hovered.filter(|_| pressed.is_none());
    if !toolbar_visible && hint_action.is_none() {
        return Ok(toolbar.bounds);
    }
    let saved = unsafe { SaveDC(dc) };
    if saved == 0 {
        return Err(Error::from_win32());
    }
    let _restore = SavedDc { dc, saved };
    unsafe {
        let pal = theme::palette();
        let old_font = SelectObject(dc, font.handle);
        if old_font.is_invalid() || old_font.0 as isize == -1 {
            return Err(Error::from_win32());
        }
        let hint_layout = if let Some(action) = hint_action {
            let label = toolbar_hint_label(action, ocr);
            let rect = measure_toolbar_hint(dc, toolbar, font, action, label)?;
            Some((rect, label))
        } else {
            None
        };
        let mut occupied = toolbar.bounds;
        if let Some((hint, _)) = hint_layout {
            occupied = RECT {
                left: occupied.left.min(hint.left),
                top: occupied.top.min(hint.top),
                right: occupied.right.max(hint.right),
                bottom: occupied.bottom.max(hint.bottom),
            };
        }
        let hint_visible = hint_layout.is_some_and(|(rect, _)| panel_visible(dc, rect, font));
        if !toolbar_visible && !hint_visible {
            return Ok(occupied);
        }
        if toolbar_visible {
            theme::draw_panel(
                dc,
                toolbar.bounds,
                font.scaled(10) as f32,
                font.dpi,
                PanelStyle {
                    fill: pal.surface,
                    border: Some(pal.border),
                    top_highlight: true,
                    shadow: true,
                },
            )?;
            for divider in &toolbar.dividers {
                if divider.bottom > divider.top {
                    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
                    SetDCBrushColor(dc, pal.divider.colorref());
                    let _ = FillRect(dc, divider, brush);
                }
            }
            if let (Some(status_rect), Some(session)) = (toolbar.ocr_status_rect, ocr) {
                let mut text: Vec<u16> = session.status_text().encode_utf16().collect();
                let mut inner = status_rect;
                SetBkMode(dc, TRANSPARENT);
                let status_color = if session.has_selection() || session.status_text().contains('✓')
                {
                    pal.text_primary
                } else {
                    pal.text_muted
                };
                SetTextColor(dc, status_color.colorref());
                let _ = DrawTextW(
                    dc,
                    &mut text,
                    &mut inner,
                    DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, pal.text_primary.colorref());
            for (action, rect) in toolbar.buttons.iter().copied() {
                let selected = (action == Action::Ocr && ocr.is_some())
                    || (action.tool().is_some() && action.tool() == document.tool)
                    || matches!(action, Action::Color(color) if color == document.style.color)
                    || matches!(action, Action::Weight(weight) if weight == document.style.weight);
                let disabled = is_action_disabled(action, document, ocr);
                let active = hovered == Some(action) && !disabled;
                let down = active && pressed == Some(action);
                if let Action::Color(color) = action {
                    if active && !selected {
                        theme::draw_panel(
                            dc,
                            rect,
                            font.scaled(6) as f32,
                            font.dpi,
                            PanelStyle {
                                fill: pal.surface_hover,
                                border: None,
                                top_highlight: false,
                                shadow: false,
                            },
                        )?;
                    }
                    let argb = annotation::COLORS[color.min(annotation::COLORS.len() - 1)];
                    let swatch = theme::Rgb::new((argb >> 16) as u8, (argb >> 8) as u8, argb as u8);
                    theme::draw_color_swatch(dc, rect, swatch, font.dpi, selected, active)?;
                    continue;
                }
                // Keep exactly ONE blue primary CTA on screen at any time:
                // - Normal / Annotation mode: Row 1 Copy Screenshot
                // - OCR mode: Row 2 Copy Text ("复制选中" / "复制全文")
                let is_primary_cta = if ocr.is_some() {
                    action == Action::OcrCopyText && !disabled
                } else {
                    action == Action::Copy && !disabled
                };
                let is_ocr_text_btn = matches!(action, Action::OcrCopyText | Action::OcrSelectAll);
                let is_clear_hot = action == Action::Clear && (active || down);
                let fill = if is_primary_cta {
                    if down {
                        pal.accent_pressed
                    } else if active {
                        pal.accent_hover
                    } else {
                        pal.accent
                    }
                } else if is_clear_hot {
                    pal.danger_surface
                } else if selected {
                    if down {
                        pal.surface_pressed
                    } else {
                        pal.accent_tint
                    }
                } else if down {
                    pal.surface_pressed
                } else if active {
                    pal.surface_hover
                } else if is_ocr_text_btn {
                    pal.secondary_button
                } else {
                    pal.surface
                };
                if is_primary_cta || is_ocr_text_btn || active || down || selected {
                    theme::draw_panel(
                        dc,
                        rect,
                        font.scaled(6) as f32,
                        font.dpi,
                        PanelStyle {
                            fill,
                            border: if selected {
                                Some(pal.accent)
                            } else if is_clear_hot && down {
                                Some(pal.danger)
                            } else if is_ocr_text_btn && !is_primary_cta {
                                Some(pal.border)
                            } else {
                                None
                            },
                            top_highlight: false,
                            shadow: false,
                        },
                    )?;
                }
                let foreground = if disabled {
                    pal.text_disabled.colorref()
                } else if is_primary_cta {
                    pal.text_on_accent.colorref()
                } else if is_clear_hot {
                    pal.danger_text.colorref()
                } else if selected {
                    pal.accent_text.colorref()
                } else {
                    pal.text_primary.colorref()
                };
                if is_ocr_text_btn {
                    let text_label = match action {
                        Action::OcrSelectAll => crate::i18n::ocr_select_all_btn(),
                        Action::OcrCopyText => ocr.map_or_else(
                            crate::i18n::ocr_copy_all_btn,
                            ocr::Session::copy_button_label,
                        ),
                        _ => "",
                    };
                    let mut wide: Vec<u16> = text_label.encode_utf16().collect();
                    let mut text_rect = rect;
                    SetTextColor(dc, foreground);
                    let _ = DrawTextW(
                        dc,
                        &mut wide,
                        &mut text_rect,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                } else {
                    draw_toolbar_icon(dc, rect, action, font.dpi, fill.colorref(), foreground)?;
                }
            }
        }
        if hint_visible {
            if let Some((rect, label)) = hint_layout {
                draw_toolbar_hint_rect(dc, rect, font, label)?;
            }
        }
        Ok(occupied)
    }
}

fn draw_toolbar_icon(
    dc: HDC,
    button: RECT,
    action: Action,
    dpi: i32,
    background: COLORREF,
    foreground: COLORREF,
) -> Result<()> {
    let side = (18 * dpi / 96)
        .min(button.right - button.left - 4)
        .min(button.bottom - button.top - 4)
        .max(1);
    // Draw code-native vector paths at 4x, then downsample for smooth strokes
    // at any DPI. There are no icon font, image file or third-party dependencies.
    let source_side = side * 4;
    let (bitmap, _) = Bitmap::new(source_side, source_side)?;
    let mut memory = MemoryDc::new()?;
    let source = memory.select(&bitmap)?;
    let brush = LOGBRUSH {
        lbStyle: BS_SOLID,
        lbColor: foreground,
        lbHatch: 0,
    };
    let pen = IconPen(unsafe {
        ExtCreatePen(
            PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND | PS_JOIN_ROUND,
            ((source_side as f32 * 1.85 / 24.0).round() as u32).max(1),
            &brush,
            None,
        )
    });
    if pen.0.is_invalid() {
        return Err(Error::from_win32());
    }
    let saved = unsafe { SaveDC(source.dc()) };
    if saved == 0 {
        return Err(Error::from_win32());
    }
    let _restore = SavedDc {
        dc: source.dc(),
        saved,
    };
    unsafe {
        let stock_brush = HBRUSH(GetStockObject(DC_BRUSH).0);
        SetDCBrushColor(source.dc(), background);
        let rect = RECT {
            left: 0,
            top: 0,
            right: source_side,
            bottom: source_side,
        };
        if FillRect(source.dc(), &rect, stock_brush) == 0 {
            return Err(Error::from_win32());
        }
        let previous = SelectObject(source.dc(), pen.0);
        if previous.is_invalid() || previous.0 as isize == -1 {
            return Err(Error::from_win32());
        }
        SelectObject(source.dc(), GetStockObject(NULL_BRUSH));
        let unit = |v: f32| (v * source_side as f32 / 24.0).round() as i32;
        let line = |points: &[(f32, f32)]| -> Result<()> {
            let points: Vec<POINT> = points
                .iter()
                .map(|(x, y)| POINT {
                    x: unit(*x),
                    y: unit(*y),
                })
                .collect();
            Polyline(source.dc(), &points).ok()
        };
        match action {
            Action::Select => {
                // Sleek minimalist pointer arrow.
                line(&[
                    (6.5, 4.0),
                    (6.5, 18.2),
                    (10.5, 14.5),
                    (13.2, 19.8),
                    (15.2, 18.8),
                    (12.6, 13.5),
                    (17.8, 13.2),
                    (6.5, 4.0),
                ])?;
            }
            Action::Rectangle => {
                // Modern 5:4 gently rounded rectangle matching Copy/Save curvature.
                RoundRect(
                    source.dc(),
                    unit(4.5),
                    unit(6.0),
                    unit(19.5),
                    unit(18.0),
                    unit(3.6),
                    unit(3.6),
                )
                .ok()?;
            }
            Action::Arrow => {
                line(&[(5.5, 18.5), (18.5, 5.5)])?;
                line(&[(11.5, 5.5), (18.5, 5.5), (18.5, 12.5)])?;
            }
            Action::Pen => {
                line(&[
                    (5.2, 15.2),
                    (15.2, 5.2),
                    (18.8, 8.8),
                    (8.8, 18.8),
                    (4.5, 19.5),
                    (5.2, 15.2),
                ])?;
                line(&[(12.8, 7.6), (16.4, 11.2)])?;
            }
            Action::Text => {
                // Serifed typography T for immediate readability.
                line(&[(5.5, 7.2), (5.5, 5.0), (18.5, 5.0), (18.5, 7.2)])?;
                line(&[(12.0, 5.0), (12.0, 19.0)])?;
                line(&[(9.0, 19.0), (15.0, 19.0)])?;
            }
            Action::Redact => {
                // Rounded square frame matching the stroke weight of Copy/Save/OCR,
                // filled with a crisp 4x4 alternating mosaic checkerboard.
                RoundRect(
                    source.dc(),
                    unit(4.5),
                    unit(4.5),
                    unit(19.5),
                    unit(19.5),
                    unit(4.0),
                    unit(4.0),
                )
                .ok()?;
                SelectObject(source.dc(), GetStockObject(NULL_PEN));
                SetDCBrushColor(source.dc(), foreground);
                SelectObject(source.dc(), stock_brush);
                let origin = 6.4;
                let step = 2.8;
                for row in 0..4 {
                    for col in 0..4 {
                        if (row + col) % 2 != 0 {
                            continue;
                        }
                        let left = origin + col as f32 * step;
                        let top = origin + row as f32 * step;
                        let cell = RECT {
                            left: unit(left),
                            top: unit(top),
                            right: unit(left + step),
                            bottom: unit(top + step),
                        };
                        let _ = FillRect(source.dc(), &cell, stock_brush);
                    }
                }
            }
            Action::Undo => {
                // Smooth circular-arc undo arrow.
                line(&[(8.8, 4.5), (4.8, 8.5), (8.8, 12.5)])?;
                line(&[
                    (5.2, 8.5),
                    (13.2, 8.5),
                    (15.8, 9.2),
                    (17.7, 10.8),
                    (18.6, 13.0),
                    (18.5, 15.4),
                    (17.2, 17.4),
                    (15.0, 18.6),
                    (11.8, 18.8),
                ])?;
            }
            Action::Color(color) => {
                SelectObject(source.dc(), GetStockObject(NULL_PEN));
                SetDCBrushColor(source.dc(), argb_colorref(annotation::COLORS[color.min(4)]));
                SelectObject(source.dc(), stock_brush);
                Ellipse(source.dc(), unit(5.5), unit(5.5), unit(18.5), unit(18.5)).ok()?;
            }
            Action::Weight(weight) => {
                // Pure solid filled dots without stroke inflation so thin/med/bold
                // read with unmistakable optical contrast.
                let radius = [2.4, 4.3, 6.4][weight.min(2)];
                SelectObject(source.dc(), GetStockObject(NULL_PEN));
                SetDCBrushColor(source.dc(), foreground);
                SelectObject(source.dc(), stock_brush);
                Ellipse(
                    source.dc(),
                    unit(12.0 - radius),
                    unit(12.0 - radius),
                    unit(12.0 + radius),
                    unit(12.0 + radius),
                )
                .ok()?;
            }
            Action::Clear => {
                // Symmetric minimalist trash bin.
                line(&[(5.0, 7.0), (19.0, 7.0)])?;
                line(&[(9.2, 7.0), (9.2, 4.5), (14.8, 4.5), (14.8, 7.0)])?;
                line(&[(6.8, 7.0), (7.8, 19.5), (16.2, 19.5), (17.2, 7.0)])?;
                line(&[(10.2, 10.5), (10.2, 16.5)])?;
                line(&[(13.8, 10.5), (13.8, 16.5)])?;
            }
            Action::Ocr => {
                // Crisp viewfinder brackets + 2 well-spaced text bars (sharp at 100% DPI).
                line(&[(7.8, 4.5), (4.5, 4.5), (4.5, 7.8)])?;
                line(&[(16.2, 4.5), (19.5, 4.5), (19.5, 7.8)])?;
                line(&[(4.5, 16.2), (4.5, 19.5), (7.8, 19.5)])?;
                line(&[(16.2, 19.5), (19.5, 19.5), (19.5, 16.2)])?;
                line(&[(8.0, 9.8), (16.0, 9.8)])?;
                line(&[(8.0, 14.2), (13.6, 14.2)])?;
            }
            Action::OcrSelectAll | Action::OcrCopyText => {}
            Action::Copy => {
                // Back sheet with matching rounded corners, cleanly knocked out
                // behind the overlapping front sheet.
                RoundRect(
                    source.dc(),
                    unit(4.5),
                    unit(4.5),
                    unit(15.5),
                    unit(15.5),
                    unit(4.4),
                    unit(4.4),
                )
                .ok()?;
                let knockout = RECT {
                    left: unit(7.4),
                    top: unit(7.4),
                    right: unit(17.5),
                    bottom: unit(17.5),
                };
                let _ = FillRect(source.dc(), &knockout, stock_brush);
                RoundRect(
                    source.dc(),
                    unit(8.5),
                    unit(8.5),
                    unit(19.5),
                    unit(19.5),
                    unit(4.4),
                    unit(4.4),
                )
                .ok()?;
            }
            Action::Save => {
                // Balanced chamfered floppy disk: save to a chosen local file.
                line(&[
                    (5.5, 4.5),
                    (15.8, 4.5),
                    (19.5, 8.2),
                    (19.5, 18.5),
                    (18.5, 19.5),
                    (5.5, 19.5),
                    (4.5, 18.5),
                    (4.5, 5.5),
                    (5.5, 4.5),
                ])?;
                line(&[(8.0, 4.5), (8.0, 8.8), (14.8, 8.8), (14.8, 4.5)])?;
                line(&[(7.5, 19.5), (7.5, 13.5), (16.5, 13.5), (16.5, 19.5)])?;
            }
            Action::Pin => {
                // Minimalist 45-degree angled pushpin optically matched to Copy/Save.
                line(&[(13.2, 4.0), (20.0, 10.8)])?;
                line(&[
                    (14.8, 5.6),
                    (10.5, 9.9),
                    (6.2, 10.6),
                    (13.4, 17.8),
                    (14.1, 13.5),
                    (18.4, 9.2),
                ])?;
                line(&[(9.8, 14.2), (4.2, 19.8)])?;
            }
            Action::Cancel => {
                line(&[(6.5, 6.5), (17.5, 17.5)])?;
                line(&[(17.5, 6.5), (6.5, 17.5)])?;
            }
        }
        if SetStretchBltMode(dc, HALFTONE) == 0 {
            return Err(Error::from_win32());
        }
        SetBrushOrgEx(dc, 0, 0, None).ok()?;
        StretchBlt(
            dc,
            button.left + (button.right - button.left - side) / 2,
            button.top + (button.bottom - button.top - side) / 2,
            side,
            side,
            source.dc(),
            0,
            0,
            source_side,
            source_side,
            SRCCOPY,
        )
        .ok()?;
    }
    Ok(())
}

struct IconPen(HPEN);
impl Drop for IconPen {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

/// Shared small close control for pinned images, with the same vector rendering,
/// crisp border, and neutral hover colors as the screenshot toolbar.
pub(crate) fn draw_close_button(
    dc: HDC,
    rect: RECT,
    dpi: u32,
    hot: bool,
    pressed: bool,
) -> Result<()> {
    let dpi = dpi.clamp(96, 768) as i32;
    let saved = unsafe { SaveDC(dc) };
    if saved == 0 {
        return Err(Error::from_win32());
    }
    let _restore = SavedDc { dc, saved };
    let pal = theme::palette();
    let fill = if pressed {
        pal.surface_pressed
    } else if hot {
        pal.surface_hover
    } else {
        pal.surface
    };
    let border = if hot || pressed {
        pal.border_strong
    } else {
        pal.border
    };
    unsafe {
        theme::draw_panel(
            dc,
            rect,
            (6 * dpi / 96) as f32,
            dpi,
            PanelStyle {
                fill,
                border: Some(border),
                top_highlight: true,
                shadow: true,
            },
        )?;
    }
    draw_toolbar_icon(
        dc,
        rect,
        Action::Cancel,
        dpi,
        fill.colorref(),
        pal.text_primary.colorref(),
    )
}

unsafe fn measure_toolbar_hint(
    dc: HDC,
    toolbar: &Toolbar,
    font: &TooltipFont,
    action: Action,
    label: &str,
) -> Result<RECT> {
    let text: Vec<u16> = label.encode_utf16().collect();
    let mut extent = SIZE::default();
    GetTextExtentPoint32W(dc, &text, &mut extent).ok()?;
    let button = toolbar
        .buttons
        .iter()
        .find(|(candidate, _)| *candidate == action)
        .map(|(_, rect)| *rect)
        .unwrap_or(toolbar.bounds);
    let width = (extent.cx + font.scaled(18)).min(toolbar.monitor.right - toolbar.monitor.left);
    let height = (extent.cy + font.scaled(8)).min(toolbar.monitor.bottom - toolbar.monitor.top);
    let left = (button.left + (button.right - button.left - width) / 2)
        .clamp(toolbar.monitor.left, toolbar.monitor.right - width);
    let gap = font.scaled(6);
    let top = (if toolbar.bounds.bottom + gap + height <= toolbar.monitor.bottom {
        toolbar.bounds.bottom + gap
    } else {
        toolbar.bounds.top - gap - height
    })
    .clamp(toolbar.monitor.top, toolbar.monitor.bottom - height);
    Ok(RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    })
}

unsafe fn draw_toolbar_hint_rect(
    dc: HDC,
    rect: RECT,
    font: &TooltipFont,
    label: &str,
) -> Result<()> {
    let saved = SaveDC(dc);
    if saved == 0 {
        return Err(Error::from_win32());
    }
    let _restore = SavedDc { dc, saved };
    let previous = SelectObject(dc, font.handle);
    if previous.is_invalid() || previous.0 as isize == -1 {
        return Err(Error::from_win32());
    }
    let mut text: Vec<u16> = label.encode_utf16().collect();
    let pal = theme::palette();
    theme::draw_panel(
        dc,
        rect,
        font.scaled(6) as f32,
        font.dpi,
        PanelStyle {
            fill: pal.surface,
            border: Some(pal.border),
            top_highlight: true,
            shadow: true,
        },
    )?;
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, pal.text_primary.colorref());
    let mut text_rect = rect;
    if DrawTextW(
        dc,
        &mut text,
        &mut text_rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    ) == 0
    {
        return Err(Error::from_win32());
    }
    Ok(())
}

struct SavedDc {
    dc: HDC,
    saved: i32,
}

impl Drop for SavedDc {
    fn drop(&mut self) {
        unsafe {
            let _ = RestoreDC(self.dc, self.saved);
        }
    }
}

struct TooltipFont {
    handle: HFONT,
    dpi: i32,
}

impl TooltipFont {
    fn for_dpi(dpi: u32) -> Result<Self> {
        Self::with_size(dpi, 13)
    }

    fn with_size(dpi: u32, pixels: i32) -> Result<Self> {
        Self::with_size_weight(dpi, pixels, FW_MEDIUM)
    }

    fn with_size_weight(dpi: u32, pixels: i32, weight: FONT_WEIGHT) -> Result<Self> {
        let dpi = dpi.clamp(96, 768) as i32;
        let handle = unsafe {
            CreateFontW(
                -pixels * dpi / 96,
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
                w!("Segoe UI"),
            )
        };
        if handle.is_invalid() {
            return Err(Error::from_win32());
        }
        Ok(Self { handle, dpi })
    }

    fn scaled(&self, pixels: i32) -> i32 {
        pixels * self.dpi / 96
    }
}

impl Drop for TooltipFont {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.handle);
        }
    }
}

struct Paint {
    hwnd: HWND,
    dc: HDC,
    info: PAINTSTRUCT,
}

impl Paint {
    fn begin(hwnd: HWND) -> Self {
        let mut info = PAINTSTRUCT::default();
        let dc = unsafe { BeginPaint(hwnd, &mut info) };
        Self { hwnd, dc, info }
    }
}

impl Drop for Paint {
    fn drop(&mut self) {
        unsafe {
            let _ = EndPaint(self.hwnd, &self.info);
        }
    }
}

// The sizing/move cursors are shared system resources and must not be freed.
struct PointerCursors {
    draw: picker::Crosshairs,
    hand: HCURSOR,
    arrow: HCURSOR,
    ibeam: HCURSOR,
    move_selection: HCURSOR,
    horizontal: HCURSOR,
    vertical: HCURSOR,
    diagonal_nwse: HCURSOR,
    diagonal_nesw: HCURSOR,
}

impl PointerCursors {
    fn load() -> Result<Self> {
        unsafe {
            Ok(Self {
                draw: picker::Crosshairs::new()?,
                hand: LoadCursorW(None, IDC_HAND)?,
                arrow: LoadCursorW(None, IDC_ARROW)?,
                ibeam: LoadCursorW(None, IDC_IBEAM)?,
                move_selection: LoadCursorW(None, IDC_SIZEALL)?,
                horizontal: LoadCursorW(None, IDC_SIZEWE)?,
                vertical: LoadCursorW(None, IDC_SIZENS)?,
                diagonal_nwse: LoadCursorW(None, IDC_SIZENWSE)?,
                diagonal_nesw: LoadCursorW(None, IDC_SIZENESW)?,
            })
        }
    }

    fn for_hit(&self, hit: Hit, state: &State, point: POINT) -> HCURSOR {
        match hit {
            Hit::Draw => self.draw.at(state, point),
            Hit::Move => self.move_selection,
            Hit::Left | Hit::Right => self.horizontal,
            Hit::Top | Hit::Bottom => self.vertical,
            Hit::TopLeft | Hit::BottomRight => self.diagonal_nwse,
            Hit::TopRight | Hit::BottomLeft => self.diagonal_nesw,
        }
    }
}

struct WindowClass {
    instance: HINSTANCE,
}

impl WindowClass {
    fn register(instance: HINSTANCE) -> Result<Self> {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&class) } == 0 {
            return Err(Error::from_win32());
        }
        Ok(Self { instance })
    }
}

impl Drop for WindowClass {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterClassW(CLASS_NAME, self.instance);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn capture_native_preview(hwnd: HWND, file: &str) -> Result<()> {
        let mut client = RECT::default();
        unsafe {
            let _ = UpdateWindow(hwnd);
            GetClientRect(hwnd, &mut client)?;
        }
        let (bitmap, bits) = Bitmap::new(client.right, client.bottom)?;
        let mut memory = MemoryDc::new()?;
        {
            let target = memory.select(&bitmap)?;
            unsafe {
                let dc = GetDC(hwnd);
                let result = BitBlt(
                    target.dc(),
                    0,
                    0,
                    client.right,
                    client.bottom,
                    dc,
                    0,
                    0,
                    SRCCOPY,
                );
                ReleaseDC(hwnd, dc);
                result?;
                GdiFlush().ok()?;
            }
        }
        let mut pixels = unsafe {
            std::slice::from_raw_parts(bits.as_ptr(), (client.right * client.bottom * 4) as usize)
        }
        .to_vec();
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        let _com = crate::save::ComApartment::initialize()?;
        crate::save::write_png(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("docs")
                .join(file),
            &CroppedImage {
                width: client.right,
                height: client.bottom,
                pixels,
            },
        )
    }

    #[test]
    #[ignore = "Briefly opens the real selection window and native text editor. Exit gooosnip first."]
    fn native_annotations_and_text_editor_survive_focus_and_export_together() -> Result<()> {
        use std::{
            thread,
            time::{Duration, Instant},
        };
        use windows::{
            core::HSTRING,
            Win32::UI::HiDpi::{
                SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            },
        };
        struct DpiGuard(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT);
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
        let previous = unsafe { GetForegroundWindow() };
        let (bitmap, bits) = Bitmap::new(800, 600)?;
        let mut source_pixels = vec![255; 800 * 600 * 4];
        for y in 260..400usize {
            for x in 580..650usize {
                let offset = (y * 800 + x) * 4;
                source_pixels[offset..offset + 4].copy_from_slice(&[230, 200, 140, 255]);
            }
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                source_pixels.as_ptr(),
                bits.as_ptr(),
                source_pixels.len(),
            );
        }
        let screen = CapturedScreen {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            bitmap,
            pixels: source_pixels,
        };
        let dpi = monitor_dpi_at(&screen, POINT { x: 699, y: 449 });
        let worker = thread::spawn(move || -> Result<()> {
            let _dpi = DpiGuard(unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            let hwnd = loop {
                if let Ok(hwnd) = unsafe { FindWindowW(CLASS_NAME, None) } {
                    break hwnd;
                }
                assert!(Instant::now() < deadline, "selection window did not open");
                thread::sleep(Duration::from_millis(10));
            };
            struct CloseGuard(HWND);
            impl Drop for CloseGuard {
                fn drop(&mut self) {
                    unsafe {
                        let _ = PostMessageW(self.0, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
            let _close = CloseGuard(hwnd);
            let send = |message, x: i32, y: i32| unsafe {
                SendMessageW(
                    hwnd,
                    message,
                    WPARAM(0),
                    LPARAM((x as u16 as usize | ((y as u16 as usize) << 16)) as isize),
                );
            };
            let click = |x, y| {
                send(WM_LBUTTONDOWN, x, y);
                send(WM_LBUTTONUP, x, y);
            };
            send(WM_LBUTTONDOWN, 80, 80);
            send(WM_MOUSEMOVE, 700, 450);
            send(WM_LBUTTONUP, 700, 450);
            let rect = RECT {
                left: 80,
                top: 80,
                right: 700,
                bottom: 450,
            };
            let monitor = RECT {
                left: 0,
                top: 0,
                right: 800,
                bottom: 600,
            };
            let action = |action, options| {
                let toolbar = Toolbar::with_options(rect, monitor, dpi, options);
                let button = toolbar
                    .buttons
                    .iter()
                    .find(|(candidate, _)| *candidate == action)
                    .unwrap()
                    .1;
                click(
                    (button.left + button.right) / 2,
                    (button.top + button.bottom) / 2,
                );
            };
            action(Action::Rectangle, false);
            send(WM_LBUTTONDOWN, 120, 120);
            send(WM_MOUSEMOVE, 300, 220);
            send(WM_LBUTTONUP, 300, 220);
            action(Action::Select, true);
            send(WM_LBUTTONDOWN, 200, 170);
            send(WM_MOUSEMOVE, 240, 190);
            send(WM_LBUTTONUP, 240, 190);
            send(WM_LBUTTONDOWN, 340, 240);
            send(WM_MOUSEMOVE, 370, 250);
            send(WM_LBUTTONUP, 370, 250);
            capture_native_preview(hwnd, "object-edit-preview.png")?;
            unsafe {
                SendMessageW(hwnd, WM_KEYDOWN, WPARAM(VK_DELETE.0 as usize), LPARAM(0));
            }
            action(Action::Undo, true);
            action(Action::Arrow, true);
            send(WM_LBUTTONDOWN, 400, 180);
            send(WM_MOUSEMOVE, 520, 300);
            send(WM_LBUTTONUP, 520, 300);
            action(Action::Select, true);
            send(WM_LBUTTONDOWN, 520, 300);
            send(WM_MOUSEMOVE, 550, 320);
            send(WM_LBUTTONUP, 550, 320);
            action(Action::Pen, true);
            send(WM_LBUTTONDOWN, 550, 150);
            send(WM_MOUSEMOVE, 580, 180);
            send(WM_MOUSEMOVE, 560, 240);
            send(WM_LBUTTONUP, 560, 240);
            action(Action::Text, true);
            let text = |value: &str, x, y| -> Result<HWND> {
                click(x, y);
                let edit = unsafe { FindWindowExW(hwnd, None, w!("EDIT"), None)? };
                unsafe {
                    let mut initial = RECT::default();
                    GetClientRect(edit, &mut initial)?;
                    assert!(
                        initial.bottom < 80,
                        "empty text editor must start with one line"
                    );
                    assert!(
                        initial.right <= 240,
                        "empty text editor is too wide for this crop"
                    );
                    use windows::Win32::System::Threading::{
                        GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS,
                    };
                    let before = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);
                    for _ in 0..50 {
                        SendMessageW(edit, WM_CHAR, WPARAM('a' as usize), LPARAM(0));
                    }
                    let mut typed = RECT::default();
                    GetClientRect(edit, &mut typed)?;
                    assert!(typed.right > initial.right, "typing must expand the editor");
                    for _ in 0..40 {
                        SendMessageW(edit, WM_CHAR, WPARAM(VK_BACK.0 as usize), LPARAM(0));
                    }
                    let mut erased = RECT::default();
                    GetClientRect(edit, &mut erased)?;
                    assert_eq!(
                        erased.right, initial.right,
                        "deleting text must shrink the editor"
                    );
                    let first = SendMessageW(
                        edit,
                        windows::Win32::UI::Controls::EM_POSFROMCHAR,
                        WPARAM(0),
                        LPARAM(0),
                    );
                    assert!(
                        first.0 as u16 as i16 >= 0,
                        "editor scrolled past the beginning after shrinking"
                    );
                    let after = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);
                    assert!(
                        after <= before + 3,
                        "resizing leaked GDI objects: {before} -> {after}"
                    );
                    let long = format!("{}\r\nsecond\r\nthird", "wide ".repeat(80));
                    SetWindowTextW(edit, &HSTRING::from(long))?;
                    let mut grown = RECT::default();
                    GetClientRect(edit, &mut grown)?;
                    assert!(
                        grown.right > initial.right && grown.bottom > initial.bottom * 2,
                        "long multiline text did not expand the editor"
                    );
                    assert!(
                        x + grown.right <= 700 && y + grown.bottom <= 450,
                        "editor escaped the crop"
                    );
                    let _ = UpdateWindow(edit);
                    let dc = GetDC(edit);
                    let top = GetPixel(dc, 450, 1);
                    let bottom = GetPixel(dc, 450, grown.bottom - 2);
                    ReleaseDC(edit, dc);
                    assert_eq!(
                        top,
                        theme::rgb(140, 200, 230),
                        "text editor hides the screenshot background"
                    );
                    let expected_bottom = if y + grown.bottom - 2 < 400 {
                        theme::rgb(140, 200, 230)
                    } else {
                        COLORREF(0x00ff_ffff)
                    };
                    assert_eq!(
                        bottom, expected_bottom,
                        "text editor background is misaligned"
                    );
                    SetWindowTextW(edit, &HSTRING::from(value))?;
                    let _ = UpdateWindow(edit);
                    let mut short = RECT::default();
                    GetClientRect(edit, &mut short)?;
                    assert!(
                        short.right < grown.right && short.bottom < grown.bottom,
                        "editor did not shrink back to its content"
                    );
                    let dc = GetDC(edit);
                    let background = GetPixel(dc, short.right - 2, short.bottom - 2);
                    ReleaseDC(edit, dc);
                    assert_eq!(
                        background,
                        COLORREF(0x00ff_ffff),
                        "shrinking stretched or tiled the transparent background"
                    );
                }
                Ok(edit)
            };
            let wait_closed = |edit: HWND| {
                let deadline = Instant::now() + Duration::from_secs(3);
                while unsafe { IsWindow(edit) }.as_bool() {
                    assert!(Instant::now() < deadline, "text editor did not finish");
                    thread::sleep(Duration::from_millis(10));
                }
                assert!(
                    unsafe { IsWindow(hwnd) }.as_bool(),
                    "finishing text cancelled the screenshot"
                );
            };
            let cancelled = text("取消这段文字", 140, 260)?;
            unsafe {
                PostMessageW(
                    cancelled,
                    WM_KEYDOWN,
                    WPARAM(VK_ESCAPE.0 as usize),
                    LPARAM(0),
                )?;
            }
            wait_closed(cancelled);
            let committed = text("中文标记 Test", 140, 260)?;
            capture_native_preview(committed, "text-editor-preview.png")?;
            unsafe {
                PostMessageW(
                    committed,
                    WM_KEYDOWN,
                    WPARAM(VK_RETURN.0 as usize),
                    LPARAM(0),
                )?;
            }
            wait_closed(committed);
            send(WM_LBUTTONDBLCLK, 190, 280);
            let reedit = unsafe { FindWindowExW(hwnd, None, w!("EDIT"), None)? };
            let mut original = [0u16; 128];
            let len = unsafe { GetWindowTextW(reedit, &mut original) } as usize;
            assert_eq!(String::from_utf16_lossy(&original[..len]), "中文标记 Test");
            unsafe {
                SetWindowTextW(reedit, w!("重新编辑的中文 Test"))?;
                PostMessageW(reedit, WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(0))?;
            }
            wait_closed(reedit);
            send(WM_LBUTTONDBLCLK, 190, 280);
            let cancelled_edit = unsafe { FindWindowExW(hwnd, None, w!("EDIT"), None)? };
            unsafe {
                SetWindowTextW(cancelled_edit, w!("这段修改应被取消"))?;
                PostMessageW(
                    cancelled_edit,
                    WM_KEYDOWN,
                    WPARAM(VK_ESCAPE.0 as usize),
                    LPARAM(0),
                )?;
            }
            wait_closed(cancelled_edit);
            text("第二处文字", 140, 320)?;
            // Copy must commit pending text, rather than canceling on focus loss.
            action(Action::Copy, true);
            Ok(())
        });
        let output = select_region(screen);
        worker.join().expect("native annotation driver panicked")?;
        unsafe {
            let _ = SetForegroundWindow(previous);
        }
        let output = output?.expect("annotation capture was cancelled");
        assert_eq!((output.image.width, output.image.height), (620, 370));
        let changed = |left: usize, top: usize, right: usize, bottom: usize| {
            (top..bottom)
                .flat_map(|y| (left..right).map(move |x| (y * 620 + x) * 4))
                .filter(|index| output.image.pixels[*index..*index + 3] != [255; 3])
                .count()
        };
        assert!(changed(35, 35, 225, 145) > 100, "rectangle missing");
        let resized_edge = (120 * 620 + 290) * 4;
        assert_eq!(
            &output.image.pixels[resized_edge..resized_edge + 3],
            &[0x55, 0x4b, 0xff],
            "moving/resizing/deleting and undoing the rectangle lost its final geometry"
        );
        assert!(changed(315, 95, 445, 225) > 100, "arrow missing");
        assert!(
            changed(445, 220, 475, 245) > 20,
            "arrow endpoint edit was not exported"
        );
        assert!(changed(465, 65, 510, 165) > 100, "freehand missing");
        assert!(
            changed(55, 175, 310, 220) > 50,
            "committed Chinese text missing"
        );
        assert!(
            changed(55, 235, 310, 285) > 50,
            "pending text was not committed on Copy"
        );
        assert_eq!(
            &output.image.pixels[..4],
            &[255; 4],
            "UI border leaked into output"
        );
        let _com = crate::save::ComApartment::initialize()?;
        let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
        crate::save::write_png(&docs.join("annotation-output.png"), &output.image)?;
        let (preview, bits) = Bitmap::new(800, 600)?;
        unsafe {
            let pixels = std::slice::from_raw_parts_mut(bits.as_ptr(), 800 * 600 * 4);
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.copy_from_slice(&[126, 126, 126, 255]);
            }
            for y in 0..370usize {
                let source = &output.image.pixels[y * 620 * 4..(y + 1) * 620 * 4];
                let start = ((80 + y) * 800 + 80) * 4;
                pixels[start..start + source.len()].copy_from_slice(source);
            }
        }
        let mut memory = MemoryDc::new()?;
        {
            let frame = memory.select(&preview)?;
            let font = TooltipFont::for_dpi(dpi as u32)?;
            let mut document = Document::default();
            document.tool = Some(Tool::Text);
            document.add_text(POINT::default(), "preview".into(), Style::default());
            let toolbar = Toolbar::with_options(
                RECT {
                    left: 80,
                    top: 80,
                    right: 700,
                    bottom: 450,
                },
                RECT {
                    left: 0,
                    top: 0,
                    right: 800,
                    bottom: 600,
                },
                dpi,
                true,
            );
            draw_toolbar_state(frame.dc(), &toolbar, &font, None, None, &document)?;
            unsafe {
                GdiFlush().ok()?;
            }
        }
        let mut pixels =
            unsafe { std::slice::from_raw_parts(bits.as_ptr(), 800 * 600 * 4) }.to_vec();
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        crate::save::write_png(
            &docs.join("annotation-preview.png"),
            &CroppedImage {
                width: 800,
                height: 600,
                pixels,
            },
        )?;
        Ok(())
    }
    use std::path::Path;

    #[test]
    #[ignore = "Renders live English and Chinese README showcase PNGs in docs/."]
    fn generate_readme_previews() -> Result<()> {
        let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
        render_readme_showcase(&docs.join("preview-en.png"), crate::i18n::Language::En)?;
        render_readme_showcase(&docs.join("preview-zh.png"), crate::i18n::Language::ZhHans)?;
        Ok(())
    }

    fn render_readme_showcase(path: &Path, lang: crate::i18n::Language) -> Result<()> {
        let _lang = crate::i18n::LanguageGuard::set(lang);
        let _theme = theme::ThemeGuard::set(theme::ResolvedTheme::Light);
        let is_zh = lang == crate::i18n::Language::ZhHans;
        let pal = theme::palette();

        // Serene 16:9-ish single-scene hero canvas with generous breathing room.
        let (width, height) = (1080, 600);
        let (screen_bmp, screen_bits) = Bitmap::new(width, height)?;
        let (out_bmp, out_bits) = Bitmap::new(width, height)?;
        let renderer = Renderer::new()?;

        // 1. Paint a refined, minimalist desktop scene onto `screen_bmp` (100% brightness).
        {
            let pixels = unsafe {
                std::slice::from_raw_parts_mut(screen_bits.as_ptr(), (width * height * 4) as usize)
            };
            // Calm cool-slate atmospheric gradient backdrop (Tokyo Night Day inspired).
            for y in 0..height {
                let ty = y as f32 / (height - 1) as f32;
                for x in 0..width {
                    let tx = x as f32 / (width - 1) as f32;
                    let dx = tx - 0.5;
                    let dy = ty - 0.45;
                    let glow = (-((dx * dx + dy * dy) * 3.2)).exp();
                    let r = (206.0 + 18.0 * glow - 16.0 * ty).clamp(0.0, 255.0) as u8;
                    let g = (213.0 + 17.0 * glow - 15.0 * ty).clamp(0.0, 255.0) as u8;
                    let b = (229.0 + 14.0 * glow - 12.0 * ty).clamp(0.0, 255.0) as u8;
                    let off = ((y * width + x) * 4) as usize;
                    pixels[off] = b;
                    pixels[off + 1] = g;
                    pixels[off + 2] = r;
                    pixels[off + 3] = 255;
                }
            }
            let mut memory = MemoryDc::new()?;
            let target = memory.select(&screen_bmp)?;
            let dc = target.dc();
            let brush = HBRUSH(unsafe { GetStockObject(DC_BRUSH).0 });

            // Minimalist floating app window extending seamlessly beyond the crop frame.
            let win = RECT {
                left: 150,
                top: 76,
                right: 930,
                bottom: 516,
            };
            unsafe {
                theme::draw_panel(
                    dc,
                    win,
                    14.0,
                    96,
                    PanelStyle {
                        fill: theme::Rgb::new(252, 253, 255),
                        border: Some(theme::Rgb::new(212, 218, 232)),
                        top_highlight: true,
                        shadow: true,
                    },
                )?;

                // Subtle window header divider & three quiet window dots.
                let header_bottom = win.top + 42;
                SetDCBrushColor(dc, theme::rgb(232, 236, 244));
                FillRect(
                    dc,
                    &RECT {
                        left: win.left + 1,
                        top: header_bottom,
                        right: win.right - 1,
                        bottom: header_bottom + 1,
                    },
                    brush,
                );
                for (i, dot_rgb) in [
                    theme::Rgb::new(236, 114, 114),
                    theme::Rgb::new(240, 196, 94),
                    theme::Rgb::new(106, 200, 140),
                ]
                .into_iter()
                .enumerate()
                {
                    let cx = win.left + 24 + i as i32 * 18;
                    let cy = win.top + 21;
                    theme::draw_panel(
                        dc,
                        RECT {
                            left: cx - 5,
                            top: cy - 5,
                            right: cx + 5,
                            bottom: cy + 5,
                        },
                        5.0,
                        96,
                        PanelStyle {
                            fill: dot_rgb,
                            border: None,
                            top_highlight: false,
                            shadow: false,
                        },
                    )?;
                }

                // Clean sidebar panel clipped inside the rounded app window.
                let win_rgn =
                    CreateRoundRectRgn(win.left + 1, win.top + 1, win.right, win.bottom, 28, 28);
                SelectClipRgn(dc, win_rgn);
                let sidebar = RECT {
                    left: win.left + 1,
                    top: header_bottom + 1,
                    right: win.left + 178,
                    bottom: win.bottom - 1,
                };
                SetDCBrushColor(dc, theme::rgb(244, 246, 251));
                FillRect(dc, &sidebar, brush);
                SetDCBrushColor(dc, theme::rgb(232, 236, 244));
                FillRect(
                    dc,
                    &RECT {
                        left: sidebar.right,
                        top: header_bottom + 1,
                        right: sidebar.right + 1,
                        bottom: win.bottom - 1,
                    },
                    brush,
                );
                SelectClipRgn(dc, HRGN::default());
                let _ = DeleteObject(win_rgn);
                for (i, w_bar) in [96, 118, 84, 108, 72].into_iter().enumerate() {
                    let y = header_bottom + 28 + i as i32 * 30;
                    let fill = if i == 1 {
                        theme::Rgb::new(222, 233, 252)
                    } else {
                        theme::Rgb::new(224, 229, 240)
                    };
                    theme::draw_panel(
                        dc,
                        RECT {
                            left: sidebar.left + 22,
                            top: y,
                            right: sidebar.left + 22 + w_bar,
                            bottom: y + 10,
                        },
                        5.0,
                        96,
                        PanelStyle {
                            fill,
                            border: None,
                            top_highlight: false,
                            shadow: false,
                        },
                    )?;
                }

                // Main content area: clean typography + two minimalist metric cards.
                let content_x = sidebar.right + 44;
                let h1_font = TooltipFont::with_size_weight(96, 24, FW_SEMIBOLD)?;
                let sub_font = TooltipFont::with_size_weight(96, 14, FW_NORMAL)?;
                let card_title_font = TooltipFont::with_size_weight(96, 13, FW_MEDIUM)?;
                let card_num_font = TooltipFont::with_size_weight(96, 22, FW_SEMIBOLD)?;

                SetBkMode(dc, TRANSPARENT);
                let old_f = SelectObject(dc, h1_font.handle);
                SetTextColor(dc, theme::rgb(34, 44, 74));
                let h1 = HSTRING::from(if is_zh {
                    "轻量、顺手的桌面截图体验"
                } else {
                    "Capture clearly, stay in flow"
                });
                TextOutW(dc, content_x, header_bottom + 38, h1.as_wide()).ok()?;

                SelectObject(dc, sub_font.handle);
                SetTextColor(dc, theme::rgb(112, 124, 158));
                let sub = HSTRING::from(if is_zh {
                    "窗口吸附、精准标注、离线 OCR 与无边框贴图，一气呵成。"
                } else {
                    "Window snapping, clean annotations, offline OCR, and pinning."
                });
                TextOutW(dc, content_x, header_bottom + 74, sub.as_wide()).ok()?;

                // Two crisp minimalist cards inside the content area.
                let card1 = RECT {
                    left: content_x,
                    top: header_bottom + 118,
                    right: content_x + 216,
                    bottom: header_bottom + 216,
                };
                let card2 = RECT {
                    left: card1.right + 20,
                    top: card1.top,
                    right: card1.right + 20 + 216,
                    bottom: card1.bottom,
                };
                for (card, label, metric, accent_bar) in [
                    (
                        card1,
                        if is_zh { "离线识别" } else { "Offline OCR" },
                        if is_zh { "本地即用" } else { "100% Local" },
                        theme::Rgb::new(46, 125, 233),
                    ),
                    (
                        card2,
                        if is_zh { "隐私打码" } else { "Redaction" },
                        "728 416",
                        theme::Rgb::new(53, 201, 135),
                    ),
                ] {
                    theme::draw_panel(
                        dc,
                        card,
                        10.0,
                        96,
                        PanelStyle {
                            fill: theme::Rgb::new(247, 249, 253),
                            border: Some(theme::Rgb::new(224, 229, 240)),
                            top_highlight: false,
                            shadow: false,
                        },
                    )?;
                    theme::draw_panel(
                        dc,
                        RECT {
                            left: card.left + 16,
                            top: card.top + 18,
                            right: card.left + 44,
                            bottom: card.top + 23,
                        },
                        2.5,
                        96,
                        PanelStyle {
                            fill: accent_bar,
                            border: None,
                            top_highlight: false,
                            shadow: false,
                        },
                    )?;
                    SelectObject(dc, card_title_font.handle);
                    SetTextColor(dc, theme::rgb(112, 124, 158));
                    let lbl = HSTRING::from(label);
                    TextOutW(dc, card.left + 16, card.top + 34, lbl.as_wide()).ok()?;
                    SelectObject(dc, card_num_font.handle);
                    SetTextColor(dc, theme::rgb(34, 44, 74));
                    let val = HSTRING::from(metric);
                    TextOutW(dc, card.left + 16, card.top + 56, val.as_wide()).ok()?;
                }

                // Subtle footer skeleton bars below the cards (extending past crop bottom).
                for (i, bar_w) in [340, 260, 190].into_iter().enumerate() {
                    let y = card1.bottom + 30 + i as i32 * 24;
                    theme::draw_panel(
                        dc,
                        RECT {
                            left: content_x,
                            top: y,
                            right: content_x + bar_w,
                            bottom: y + 10,
                        },
                        5.0,
                        96,
                        PanelStyle {
                            fill: theme::Rgb::new(232, 236, 244),
                            border: None,
                            top_highlight: false,
                            shadow: false,
                        },
                    )?;
                }

                SelectObject(dc, old_f);
                GdiFlush().ok()?;
            }
        }

        // Snapshot full-resolution screen pixels before dimming.
        let screen_pixels = unsafe {
            std::slice::from_raw_parts(screen_bits.as_ptr(), (width * height * 4) as usize)
        }
        .to_vec();
        let screen = CapturedScreen {
            x: 0,
            y: 0,
            width,
            height,
            bitmap: screen_bmp,
            pixels: screen_pixels,
        };
        let dimmed = Bitmap::dimmed(&screen)?;

        // 2. Compose the authentic frozen overlay: dimmed surround + bright crisp selection.
        let sel = RECT {
            left: 344,
            top: 132,
            right: 856,
            bottom: 384,
        };
        let mut doc = Document::default();
        // Show both an outline and an opaque particle redaction at native scale.
        doc.style.color = 0;
        doc.style.weight = 1;
        doc.tool = Some(annotation::Tool::Rectangle);
        doc.begin(POINT { x: 367, y: 231 }, sel, 96);
        doc.end(POINT { x: 593, y: 339 }, sel);
        doc.tool = Some(Tool::Redact);
        doc.begin(POINT { x: 625, y: 294 }, sel, 96);
        doc.end(POINT { x: 767, y: 316 }, sel);
        doc.deselect();
        doc.tool = None;

        let mut cropped = screen.crop(sel)?;
        renderer.apply(
            &mut cropped,
            POINT {
                x: sel.left,
                y: sel.top,
            },
            &doc,
        )?;
        let (annotated_bmp, annotated_bits) = Bitmap::new(cropped.width, cropped.height)?;
        unsafe {
            std::ptr::copy_nonoverlapping(
                cropped.pixels.as_ptr(),
                annotated_bits.as_ptr(),
                cropped.pixels.len(),
            );
        }

        {
            let mut out_dc = MemoryDc::new()?;
            let mut dim_dc = MemoryDc::new()?;
            let mut ann_dc = MemoryDc::new()?;
            let out = out_dc.select(&out_bmp)?;
            let dim = dim_dc.select(&dimmed)?;
            let ann = ann_dc.select(&annotated_bmp)?;
            let dc = out.dc();
            let brush = HBRUSH(unsafe { GetStockObject(DC_BRUSH).0 });
            let font = TooltipFont::for_dpi(96)?;
            let full = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };

            unsafe {
                BitBlt(dc, 0, 0, width, height, dim.dc(), 0, 0, SRCCOPY)?;
                BitBlt(
                    dc,
                    sel.left,
                    sel.top,
                    cropped.width,
                    cropped.height,
                    ann.dc(),
                    0,
                    0,
                    SRCCOPY,
                )?;

                // Crisp 2px brand-accent selection border + 8 anti-aliased handles.
                SetDCBrushColor(dc, pal.accent.colorref());
                for inset in 0..2 {
                    let b = RECT {
                        left: sel.left + inset,
                        top: sel.top + inset,
                        right: sel.right - inset,
                        bottom: sel.bottom - inset,
                    };
                    FrameRect(dc, &b, brush);
                }
                for pt in handle_points(sel) {
                    theme::draw_handle(dc, pt, 96, width, height)?;
                }

                // Iconic single-row floating toolbar with one understated hover hint.
                let toolbar = Toolbar::new(sel, full, 96);
                let area =
                    draw_toolbar_state(dc, &toolbar, &font, Some(Action::Redact), None, &doc)?;
                draw_dimensions(dc, sel, &screen, &font, Some(area))?;
                GdiFlush().ok()?;
            }
        }

        let mut pixels =
            unsafe { std::slice::from_raw_parts(out_bits.as_ptr(), (width * height * 4) as usize) }
                .to_vec();
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }
        crate::save::write_png(
            path,
            &CroppedImage {
                width,
                height,
                pixels,
            },
        )
    }

    #[test]
    fn selection_cursor_is_visible_on_dimmed_white_and_other_backgrounds() -> Result<()> {
        let cursors = PointerCursors::load()?;
        for (name, cursor) in [
            ("white crosshair", cursors.draw.get(false)),
            ("black crosshair", cursors.draw.get(true)),
            ("move", cursors.move_selection),
            ("horizontal", cursors.horizontal),
            ("vertical", cursors.vertical),
            ("diagonal NW-SE", cursors.diagonal_nwse),
            ("diagonal NE-SW", cursors.diagonal_nesw),
        ] {
            for background in [0u8, 127, 128, 255] {
                let (bitmap, bits) = Bitmap::new(32, 32)?;
                {
                    let pixels =
                        unsafe { std::slice::from_raw_parts_mut(bits.as_ptr(), 32 * 32 * 4) };
                    for pixel in pixels.chunks_exact_mut(4) {
                        pixel.copy_from_slice(&[background, background, background, 255]);
                    }
                }
                let mut memory = MemoryDc::new()?;
                {
                    let target = memory.select(&bitmap)?;
                    unsafe {
                        DrawIconEx(
                            target.dc(),
                            0,
                            0,
                            HICON(cursor.0),
                            32,
                            32,
                            0,
                            None,
                            DI_NORMAL,
                        )?;
                        GdiFlush().ok()?;
                    }
                }
                let pixels = unsafe { std::slice::from_raw_parts(bits.as_ptr(), 32 * 32 * 4) };
                let contrasting_pixels = pixels
                    .chunks_exact(4)
                    .filter(|pixel| {
                        pixel[..3]
                            .iter()
                            .any(|value| value.abs_diff(background) >= 96)
                    })
                    .count();
                assert!(contrasting_pixels >= 20,
                "{name} cursor disappears on gray {background}: only {contrasting_pixels} high-contrast pixels");
            }
        }
        Ok(())
    }

    #[test]
    fn undo_is_disabled_while_ocr_mode_is_active() {
        let mut doc = Document::default();
        doc.add_text(POINT { x: 10, y: 10 }, "note".into(), Style::default());
        assert!(doc.can_undo());
        assert!(!is_action_disabled(Action::Undo, &doc, None));

        let session = ocr::Session::preview(
            RECT {
                left: 0,
                top: 0,
                right: 100,
                bottom: 50,
            },
            crate::ocr_selection::Selection::new(gooosnip_ocr::OcrResult {
                backend: "test",
                width: 100,
                height: 50,
                lines: vec![],
            }),
        );
        assert!(is_action_disabled(Action::Undo, &doc, Some(&session)));
        assert!(!toolbar_hint_label(Action::Cancel, Some(&session)).contains("Esc"));
        assert!(toolbar_hint_label(Action::Ocr, Some(&session)).contains("Esc"));
        assert!(toolbar_hint_label(Action::Cancel, None).contains("Esc"));
    }

    #[test]
    fn redaction_toolbar_stays_single_row_and_renders_cleanly_in_light_and_dark_themes(
    ) -> Result<()> {
        let (bmp, _) = Bitmap::new(640, 200)?;
        let mut memory = MemoryDc::new()?;
        let target = memory.select(&bmp)?;
        let font = TooltipFont::for_dpi(96)?;
        let mut doc = Document::default();
        doc.tool = Some(Tool::Redact);
        doc.begin(
            POINT { x: 40, y: 40 },
            RECT {
                left: 0,
                top: 0,
                right: 640,
                bottom: 200,
            },
            96,
        );
        doc.end(
            POINT { x: 200, y: 80 },
            RECT {
                left: 0,
                top: 0,
                right: 640,
                bottom: 200,
            },
        );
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
                let toolbar = Toolbar::with_config(
                    RECT {
                        left: 40,
                        top: 20,
                        right: 560,
                        bottom: 90,
                    },
                    RECT {
                        left: 0,
                        top: 0,
                        right: 640,
                        bottom: 200,
                    },
                    96,
                    ToolbarConfig {
                        annotation_options: !doc.is_redaction_active(),
                        ocr_available: true,
                        ocr_active: false,
                    },
                );
                assert!(!toolbar
                    .buttons
                    .iter()
                    .any(|(a, _)| matches!(a, Action::Color(_) | Action::Weight(_))));
                for hover in [None, Some(Action::Redact), Some(Action::Copy)] {
                    draw_toolbar_state(target.dc(), &toolbar, &font, hover, None, &doc)?;
                }
            }
        }
        Ok(())
    }

    #[test]
    fn detaching_ime_from_overlay_preserves_child_text_editor_ime() -> Result<()> {
        let parent = Window(unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                None,
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                320,
                240,
                None,
                None,
                None,
                None,
            )?
        });
        unsafe {
            let _ = ImmAssociateContext(parent.0, HIMC::default());
        }
        let parent_ime = unsafe { ImmGetContext(parent.0) };
        assert!(parent_ime.0.is_null(), "overlay window should not use IME");

        let edit = Window(unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                None,
                WS_CHILD,
                10,
                10,
                120,
                30,
                parent.0,
                HMENU(1001usize as *mut _),
                None,
                None,
            )?
        });
        let edit_ime = unsafe { ImmGetContext(edit.0) };
        assert!(
            !edit_ime.0.is_null(),
            "child EDIT control must keep its IME context for CJK text annotations"
        );
        unsafe {
            let _ = ImmReleaseContext(edit.0, edit_ime);
        }
        Ok(())
    }
}
