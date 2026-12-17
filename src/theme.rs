//! Shared Tokyo Night Day (Light) & Tokyo Night (Dark) design tokens,
//! Windows system theme detection, registry persistence, and analytical
//! anti-aliased surface rendering.
//!
//! All UI surfaces (frozen overlay selection, dimension HUD, floating toolbar,
//! hover tooltips, pinned image close button, and shortcut settings window)
//! read from the active `Palette` so light and dark appearances stay 100% aligned.

use crate::capture::{Bitmap, MemoryDc};
use std::sync::atomic::{AtomicU8, Ordering};
use windows::{
    core::{w, Result, PCWSTR},
    Win32::{
        Foundation::{COLORREF, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, POINT, RECT},
        Graphics::Gdi::{BitBlt, GdiFlush, HDC, SRCCOPY},
        System::Registry::*,
    },
};

const SETTINGS_KEY: PCWSTR = w!("Software\\gooosnip");
const THEME_VALUE_NAME: PCWSTR = w!("ThemeMode");
const PERSONALIZE_KEY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const APPS_USE_LIGHT_THEME: PCWSTR = w!("AppsUseLightTheme");

/// Build a Win32 COLORREF (0x00BBGGRR) from intuitive RGB channels.
pub(crate) const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rgb {
    pub(crate) r: u8,
    pub(crate) g: u8,
    pub(crate) b: u8,
}

impl Rgb {
    pub(crate) const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub(crate) const fn colorref(self) -> COLORREF {
        rgb(self.r, self.g, self.b)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ThemeMode {
    /// Follow Windows system light/dark mode; falls back to Light if unreadable.
    #[default]
    Auto = 0,
    /// Tokyo Night Day (Light).
    Light = 1,
    /// Tokyo Night (Dark).
    Dark = 2,
}

impl ThemeMode {
    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Auto),
            1 => Some(Self::Light),
            2 => Some(Self::Dark),
            _ => None,
        }
    }

    pub(crate) fn load() -> Self {
        Self::read_from(SETTINGS_KEY).unwrap_or(Self::Auto)
    }

    fn read_from(subkey: PCWSTR) -> Result<Self> {
        let mut value = 0u32;
        let mut size = 4u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                THEME_VALUE_NAME,
                RRF_RT_REG_DWORD,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut size),
            )
        };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            return Ok(Self::Auto);
        }
        status.ok()?;
        Ok(Self::from_u8(value as u8).unwrap_or(Self::Auto))
    }

    #[cfg(test)]
    fn save_to(self, subkey: PCWSTR) -> Result<()> {
        let mut key = HKEY::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey,
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
            .ok()?;
        }
        struct Key(HKEY);
        impl Drop for Key {
            fn drop(&mut self) {
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
        let key = Key(key);
        let raw = self as u32;
        unsafe {
            RegSetValueExW(
                key.0,
                THEME_VALUE_NAME,
                0,
                REG_DWORD,
                Some(&raw.to_le_bytes()),
            )
            .ok()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ResolvedTheme {
    Light = 1,
    Dark = 2,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Palette {
    pub(crate) is_dark: bool,
    pub(crate) surface: Rgb,
    pub(crate) surface_recessed: Rgb,
    pub(crate) surface_elevated: Rgb,
    pub(crate) surface_hover: Rgb,
    pub(crate) surface_pressed: Rgb,
    pub(crate) secondary_button: Rgb,
    pub(crate) disabled_accent_surface: Rgb,

    pub(crate) border: Rgb,
    pub(crate) border_strong: Rgb,
    pub(crate) divider: Rgb,
    pub(crate) top_highlight: Rgb,

    pub(crate) accent: Rgb,
    pub(crate) accent_hover: Rgb,
    pub(crate) accent_pressed: Rgb,
    pub(crate) accent_tint: Rgb,
    pub(crate) accent_surface: Rgb,
    pub(crate) accent_text: Rgb,

    pub(crate) danger: Rgb,
    pub(crate) danger_surface: Rgb,
    pub(crate) danger_text: Rgb,

    pub(crate) text_primary: Rgb,
    pub(crate) text_muted: Rgb,
    pub(crate) text_disabled: Rgb,
    pub(crate) text_on_accent: Rgb,
    pub(crate) handle_fill: Rgb,
    pub(crate) swatch_ring: Rgb,
    pub(crate) ghost_cap_fill: Rgb,
    pub(crate) shadow_strength: f32,
}

/// Tokyo Night Day — crisp cool porcelain-indigo light theme.
pub(crate) const TOKYO_NIGHT_DAY: Palette = Palette {
    is_dark: false,
    surface: Rgb::new(236, 238, 245), // #ECEEF5 airy Tokyo Day panel
    surface_recessed: Rgb::new(220, 224, 236), // #DCE0EC recessed well
    surface_elevated: Rgb::new(247, 248, 252), // #F7F8FC tactile keycap
    surface_hover: Rgb::new(222, 226, 239), // #DEE2EF soft hover
    surface_pressed: Rgb::new(207, 213, 230), // #CFD5E6 active press
    secondary_button: Rgb::new(245, 246, 251), // #F5F6FB crisp light button
    disabled_accent_surface: Rgb::new(212, 219, 235),

    border: Rgb::new(196, 202, 220), // #C4CADC subtle cool edge
    border_strong: Rgb::new(165, 174, 200), // #A5AEC8 crisp rim
    divider: Rgb::new(210, 215, 230), // #D2D7E6 hairline divider
    top_highlight: Rgb::new(255, 255, 255), // pure crisp specular sheen

    accent: Rgb::new(46, 125, 233), // #2E7DE9 official Tokyo Night Day blue
    accent_hover: Rgb::new(30, 108, 216), // #1E6CD8 richer cobalt on hover
    accent_pressed: Rgb::new(23, 88, 184), // #1758B8 pressed blue
    accent_tint: Rgb::new(214, 228, 251), // #D6E4FB active tool / keycap wash
    accent_surface: Rgb::new(225, 235, 251), // #E1EBFB live modifier card tint
    accent_text: Rgb::new(30, 96, 196), // #1E60C4 high-contrast cobalt label

    danger: Rgb::new(245, 42, 101), // #F52A65 official Tokyo Night Day crimson
    danger_surface: Rgb::new(251, 230, 237), // #FBE6ED soft rose error wash
    danger_text: Rgb::new(198, 40, 84), // #C62854 legible crimson status

    text_primary: Rgb::new(43, 58, 103), // #2B3A67 Tokyo Day deep indigo ink
    text_muted: Rgb::new(97, 114, 176),  // #6172B0 official Tokyo Day fg_dark
    text_disabled: Rgb::new(152, 162, 194), // #98A2C2 muted disabled text
    text_on_accent: Rgb::new(255, 255, 255),
    handle_fill: Rgb::new(255, 255, 255),
    swatch_ring: Rgb::new(46, 125, 233), // cobalt ring visible on light surface
    ghost_cap_fill: Rgb::new(232, 235, 245),
    shadow_strength: 0.22,
};

/// Tokyo Night — signature midnight indigo & periwinkle dark theme.
pub(crate) const TOKYO_NIGHT_DARK: Palette = Palette {
    is_dark: true,
    surface: Rgb::new(26, 27, 38), // #1A1B26 official Tokyo Night bg
    surface_recessed: Rgb::new(19, 20, 28), // #13141C deep obsidian-indigo well
    surface_elevated: Rgb::new(36, 40, 59), // #24283B official Tokyo Night Storm bg
    surface_hover: Rgb::new(41, 46, 66), // #292E42 official bg_highlight
    surface_pressed: Rgb::new(52, 59, 88), // #343B58 active press
    secondary_button: Rgb::new(32, 36, 52), // #202434 dark slate button
    disabled_accent_surface: Rgb::new(34, 40, 58),

    border: Rgb::new(59, 66, 97),           // #3B4261 official fg_gutter
    border_strong: Rgb::new(84, 92, 126),   // #545C7E official dark5
    divider: Rgb::new(41, 46, 66),          // #292E42 subtle separator
    top_highlight: Rgb::new(115, 122, 162), // #737AA2 cool lavender rim sheen

    accent: Rgb::new(61, 122, 245), // #3D7AF5 vibrant Tokyo blue for white-text CTA
    accent_hover: Rgb::new(86, 144, 255), // #5690FF lifted hover blue
    accent_pressed: Rgb::new(46, 99, 212), // #2E63D4 pressed blue
    accent_tint: Rgb::new(35, 48, 79), // #23304F blue wash for active tool/keycap
    accent_surface: Rgb::new(24, 30, 48), // #181E30 live modifier card tint
    accent_text: Rgb::new(122, 162, 247), // #7AA2F7 official Tokyo Night blue

    danger: Rgb::new(247, 118, 142), // #F7768E official Tokyo Night red
    danger_surface: Rgb::new(45, 29, 40), // #2D1D28 warm plum error wash
    danger_text: Rgb::new(255, 148, 168), // #FF94A8 crisp coral status

    text_primary: Rgb::new(213, 221, 251), // #D5DDFB bright periwinkle frost
    text_muted: Rgb::new(126, 138, 184),   // #7E8AB8 legible lavender comment
    text_disabled: Rgb::new(84, 92, 126),  // #545C7E muted disabled text
    text_on_accent: Rgb::new(255, 255, 255),
    handle_fill: Rgb::new(240, 244, 255),
    swatch_ring: Rgb::new(240, 244, 255),
    ghost_cap_fill: Rgb::new(26, 29, 44),
    shadow_strength: 0.36,
};

static ACTIVE_MODE: AtomicU8 = AtomicU8::new(ThemeMode::Auto as u8);
static ACTIVE_RESOLVED: AtomicU8 = AtomicU8::new(ResolvedTheme::Light as u8);

/// Read Windows `AppsUseLightTheme`. Falls back to `ResolvedTheme::Light` if
/// the value is missing or unreadable (per default-light policy).
pub(crate) fn detect_system_theme() -> ResolvedTheme {
    let mut value = 1u32;
    let mut size = 4u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PERSONALIZE_KEY,
            APPS_USE_LIGHT_THEME,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() && value == 0 {
        ResolvedTheme::Dark
    } else {
        ResolvedTheme::Light
    }
}

fn resolve(mode: ThemeMode) -> ResolvedTheme {
    match mode {
        ThemeMode::Auto => detect_system_theme(),
        ThemeMode::Light => ResolvedTheme::Light,
        ThemeMode::Dark => ResolvedTheme::Dark,
    }
}

/// Load persisted `ThemeMode` from HKCU and resolve the initial active palette.
pub(crate) fn initialize() -> ThemeMode {
    let mode = ThemeMode::load();
    apply_mode(mode);
    mode
}

#[cfg(test)]
thread_local! {
    static TEST_THEME_OVERRIDE: std::cell::Cell<Option<ResolvedTheme>> =
        const { std::cell::Cell::new(None) };
}

pub(crate) fn mode() -> ThemeMode {
    #[cfg(test)]
    if let Some(theme) = TEST_THEME_OVERRIDE.with(|c| c.get()) {
        return match theme {
            ResolvedTheme::Light => ThemeMode::Light,
            ResolvedTheme::Dark => ThemeMode::Dark,
        };
    }
    ThemeMode::from_u8(ACTIVE_MODE.load(Ordering::Relaxed)).unwrap_or(ThemeMode::Auto)
}

pub(crate) fn resolved() -> ResolvedTheme {
    #[cfg(test)]
    if let Some(theme) = TEST_THEME_OVERRIDE.with(|c| c.get()) {
        return theme;
    }
    if ACTIVE_RESOLVED.load(Ordering::Relaxed) == ResolvedTheme::Dark as u8 {
        ResolvedTheme::Dark
    } else {
        ResolvedTheme::Light
    }
}

pub(crate) fn palette() -> &'static Palette {
    palette_for(resolved())
}

pub(crate) fn palette_for(theme: ResolvedTheme) -> &'static Palette {
    match theme {
        ResolvedTheme::Light => &TOKYO_NIGHT_DAY,
        ResolvedTheme::Dark => &TOKYO_NIGHT_DARK,
    }
}

pub(crate) fn apply_mode(mode: ThemeMode) -> bool {
    ACTIVE_MODE.store(mode as u8, Ordering::Relaxed);
    let next = resolve(mode);
    let prev = ACTIVE_RESOLVED.swap(next as u8, Ordering::Relaxed);
    prev != next as u8
}

/// Re-query Windows system light/dark preference when in `ThemeMode::Auto`.
/// Returns `true` if the resolved palette changed.
pub(crate) fn sync_system_theme() -> bool {
    let current_mode = mode();
    if current_mode != ThemeMode::Auto {
        return false;
    }
    let next = detect_system_theme();
    let prev = ACTIVE_RESOLVED.swap(next as u8, Ordering::Relaxed);
    prev != next as u8
}

#[cfg(test)]
pub(crate) struct ThemeGuard {
    prev: Option<ResolvedTheme>,
}

#[cfg(test)]
impl ThemeGuard {
    pub(crate) fn set(theme: ResolvedTheme) -> Self {
        let prev = TEST_THEME_OVERRIDE.with(|c| c.replace(Some(theme)));
        Self { prev }
    }
}

#[cfg(test)]
impl Drop for ThemeGuard {
    fn drop(&mut self) {
        TEST_THEME_OVERRIDE.with(|c| c.set(self.prev));
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PanelStyle {
    pub(crate) fill: Rgb,
    pub(crate) border: Option<Rgb>,
    pub(crate) top_highlight: bool,
    pub(crate) shadow: bool,
}

/// Signed distance to an axis-aligned rounded box centered at the origin.
#[inline]
pub(crate) fn sd_rounded_box(px: f32, py: f32, half_w: f32, half_h: f32, radius: f32) -> f32 {
    let r = radius.min(half_w).min(half_h).max(0.0);
    let qx = px.abs() - (half_w - r);
    let qy = py.abs() - (half_h - r);
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Rgb::new(
        (a.r as f32 * inv + b.r as f32 * t + 0.5) as u8,
        (a.g as f32 * inv + b.g as f32 * t + 0.5) as u8,
        (a.b as f32 * inv + b.b as f32 * t + 0.5) as u8,
    )
}

#[inline]
fn blend_over(dst: &mut [u8], src: Rgb, alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.001 {
        return;
    }
    let inv = 1.0 - a;
    dst[0] = (dst[0] as f32 * inv + src.b as f32 * a + 0.5) as u8;
    dst[1] = (dst[1] as f32 * inv + src.g as f32 * a + 0.5) as u8;
    dst[2] = (dst[2] as f32 * inv + src.r as f32 * a + 0.5) as u8;
}

#[inline]
fn darken(dst: &mut [u8], alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.001 {
        return;
    }
    let keep = 1.0 - a;
    // Tint shadow with subtle Tokyo Night indigo rather than muddy neutral gray.
    dst[0] = (dst[0] as f32 * keep + 22.0 * a + 0.5) as u8;
    dst[1] = (dst[1] as f32 * keep + 12.0 * a + 0.5) as u8;
    dst[2] = (dst[2] as f32 * keep + 10.0 * a + 0.5) as u8;
}

/// Draw a mathematically anti-aliased rounded panel with optional crisp 1px
/// border, subtle top-edge light catch, and soft drop shadow, composited
/// directly onto the destination DC's existing pixels.
pub(crate) unsafe fn draw_panel(
    dc: HDC,
    rect: RECT,
    radius: f32,
    dpi: i32,
    style: PanelStyle,
) -> Result<()> {
    draw_panel_with_palette(dc, rect, radius, dpi, style, palette())
}

pub(crate) unsafe fn draw_panel_with_palette(
    dc: HDC,
    rect: RECT,
    radius: f32,
    dpi: i32,
    style: PanelStyle,
    pal: &Palette,
) -> Result<()> {
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return Ok(());
    }
    let scale = (dpi.max(96) as f32) / 96.0;
    let (pad_x, pad_top, pad_bottom, shadow_blur, shadow_y) = if style.shadow {
        let blur = (6.0 * scale).max(4.0);
        let y_off = (2.0 * scale).max(1.0);
        let side = (blur * 1.6).ceil() as i32;
        (
            side,
            (side - y_off as i32).max(2),
            side + y_off.ceil() as i32,
            blur,
            y_off,
        )
    } else {
        (1, 1, 1, 0.0, 0.0)
    };

    let buf_left = rect.left - pad_x;
    let buf_top = rect.top - pad_top;
    let buf_w = width + pad_x * 2;
    let buf_h = height + pad_top + pad_bottom;

    let (bitmap, bits) = Bitmap::new(buf_w, buf_h)?;
    let mut memory = MemoryDc::new()?;
    let target = memory.select(&bitmap)?;
    BitBlt(
        target.dc(),
        0,
        0,
        buf_w,
        buf_h,
        dc,
        buf_left,
        buf_top,
        SRCCOPY,
    )?;
    GdiFlush().ok()?;

    let pixels = std::slice::from_raw_parts_mut(bits.as_ptr(), (buf_w * buf_h * 4) as usize);
    let half_w = width as f32 * 0.5;
    let half_h = height as f32 * 0.5;
    let cx = pad_x as f32 + half_w;
    let cy = pad_top as f32 + half_h;
    let border_w = (1.0 * scale).clamp(1.0, 2.0);
    let radius = radius.min(half_w).min(half_h);
    let highlight_mix = if pal.is_dark { 0.28 } else { 0.55 };

    for y in 0..buf_h {
        let py = y as f32 + 0.5 - cy;
        let row_off = (y * buf_w * 4) as usize;
        for x in 0..buf_w {
            let px = x as f32 + 0.5 - cx;
            let pixel = &mut pixels[row_off + (x as usize) * 4..row_off + (x as usize) * 4 + 4];

            let d = sd_rounded_box(px, py, half_w, half_h, radius);
            if style.shadow && d > -1.0 {
                let ds = sd_rounded_box(px, py - shadow_y, half_w - 0.5, half_h - 0.5, radius);
                let norm = ds.max(0.0) / shadow_blur;
                let shadow_a = pal.shadow_strength * (-norm * norm * 1.9).exp();
                darken(pixel, shadow_a);
            }

            let fill_a = 1.0 - smoothstep(-0.55, 0.55, d);
            if fill_a <= 0.001 {
                continue;
            }
            let mut color = style.fill;
            if style.top_highlight && py < 0.0 {
                // Whisper-subtle specular sheen along the inner top edge.
                let inner_d = d + border_w;
                let band = (1.0 - smoothstep(0.0, 1.2 * scale, (inner_d + 0.5 * scale).abs()))
                    * smoothstep(-0.15, -half_h * 0.72, py);
                if band > 0.001 {
                    color = lerp_rgb(color, pal.top_highlight, band * highlight_mix);
                }
            }
            if let Some(border) = style.border {
                let border_t = smoothstep(-border_w - 0.5, -border_w + 0.5, d);
                if border_t > 0.001 {
                    color = lerp_rgb(color, border, border_t);
                }
            }
            blend_over(pixel, color, fill_a);
        }
    }

    BitBlt(
        dc,
        buf_left,
        buf_top,
        buf_w,
        buf_h,
        target.dc(),
        0,
        0,
        SRCCOPY,
    )?;
    Ok(())
}

/// Draw an anti-aliased circular resize handle (white core, brand accent ring,
/// subtle dark outer contrast halo) centered at `point`.
pub(crate) unsafe fn draw_handle(
    dc: HDC,
    point: POINT,
    dpi: i32,
    clip_width: i32,
    clip_height: i32,
) -> Result<()> {
    draw_handle_sized(dc, point, dpi, 1.0, clip_width, clip_height)
}

/// Same unified anti-aliased handle at a custom scale factor (e.g. `0.85` for
/// annotation object handles so they feel cohesive with the main crop handles).
pub(crate) unsafe fn draw_handle_sized(
    dc: HDC,
    point: POINT,
    dpi: i32,
    size_factor: f32,
    clip_width: i32,
    clip_height: i32,
) -> Result<()> {
    let pal = palette();
    let scale = (dpi.max(96) as f32) / 96.0;
    let outer_r = 4.2 * scale * size_factor;
    let ring_w = (1.6 * scale * size_factor).max(1.3);
    let pad = (outer_r + 3.0 * scale).ceil() as i32;

    let left = (point.x - pad).max(0);
    let top = (point.y - pad).max(0);
    let right = (point.x + pad + 1).min(clip_width);
    let bottom = (point.y + pad + 1).min(clip_height);
    let w = right - left;
    let h = bottom - top;
    if w <= 0 || h <= 0 {
        return Ok(());
    }

    let (bitmap, bits) = Bitmap::new(w, h)?;
    let mut memory = MemoryDc::new()?;
    let target = memory.select(&bitmap)?;
    BitBlt(target.dc(), 0, 0, w, h, dc, left, top, SRCCOPY)?;
    GdiFlush().ok()?;

    let pixels = std::slice::from_raw_parts_mut(bits.as_ptr(), (w * h * 4) as usize);
    let cx = (point.x - left) as f32 + 0.5;
    let cy = (point.y - top) as f32 + 0.5;

    for y in 0..h {
        let dy = y as f32 + 0.5 - cy;
        let row_off = (y * w * 4) as usize;
        for x in 0..w {
            let dx = x as f32 + 0.5 - cx;
            let dist = dx.hypot(dy);
            let pixel = &mut pixels[row_off + (x as usize) * 4..row_off + (x as usize) * 4 + 4];

            // Subtle dark halo so handles read crisply on bright white content.
            if dist > outer_r - 0.5 {
                let halo_d = (dist - outer_r).max(0.0) / (2.0 * scale);
                let halo_a = 0.28 * (-halo_d * halo_d * 2.2).exp();
                darken(pixel, halo_a);
            }

            let outer_a = 1.0 - smoothstep(outer_r - 0.55, outer_r + 0.55, dist);
            if outer_a <= 0.001 {
                continue;
            }
            let inner_r = (outer_r - ring_w).max(1.2);
            let inner_t = 1.0 - smoothstep(inner_r - 0.55, inner_r + 0.55, dist);
            let color = lerp_rgb(pal.accent, pal.handle_fill, inner_t);
            blend_over(pixel, color, outer_a);
        }
    }

    BitBlt(dc, left, top, w, h, target.dc(), 0, 0, SRCCOPY)?;
    Ok(())
}

/// Draw a sleek anti-aliased color swatch circle with an optional crisp outer
/// selection ring adapted to both Tokyo Night Day and Tokyo Night.
pub(crate) unsafe fn draw_color_swatch(
    dc: HDC,
    rect: RECT,
    swatch: Rgb,
    dpi: i32,
    selected: bool,
    hovered: bool,
) -> Result<()> {
    let pal = palette();
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return Ok(());
    }
    let scale = (dpi.max(96) as f32) / 96.0;
    let max_r = (w.min(h) as f32 * 0.5 - 1.5 * scale).max(2.0);
    let ring_outer = (8.8 * scale).min(max_r);
    let ring_w = (1.55 * scale).max(1.25);
    let dot_r = if selected {
        (5.4 * scale)
            .min(ring_outer - ring_w - 1.5 * scale)
            .max(2.0)
    } else if hovered {
        (6.6 * scale).min(max_r)
    } else {
        (5.9 * scale).min(max_r)
    };

    let (bitmap, bits) = Bitmap::new(w, h)?;
    let mut memory = MemoryDc::new()?;
    let target = memory.select(&bitmap)?;
    BitBlt(target.dc(), 0, 0, w, h, dc, rect.left, rect.top, SRCCOPY)?;
    GdiFlush().ok()?;

    let pixels = std::slice::from_raw_parts_mut(bits.as_ptr(), (w * h * 4) as usize);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let rim_w = (1.0 * scale).clamp(0.9, 1.5);
    let rim_target = if pal.is_dark {
        pal.surface
    } else {
        pal.border_strong
    };
    let rim_strength = if pal.is_dark { 0.22 } else { 0.45 };

    for y in 0..h {
        let dy = y as f32 + 0.5 - cy;
        let row_off = (y * w * 4) as usize;
        for x in 0..w {
            let dx = x as f32 + 0.5 - cx;
            let dist = dx.hypot(dy);
            let pixel = &mut pixels[row_off + (x as usize) * 4..row_off + (x as usize) * 4 + 4];

            if selected {
                let ring_in = ring_outer - ring_w;
                let ring_a = (1.0 - smoothstep(ring_outer - 0.55, ring_outer + 0.55, dist))
                    * smoothstep(ring_in - 0.55, ring_in + 0.55, dist);
                if ring_a > 0.001 {
                    blend_over(pixel, pal.swatch_ring, ring_a * 0.94);
                }
            }

            let dot_a = 1.0 - smoothstep(dot_r - 0.55, dot_r + 0.55, dist);
            if dot_a > 0.001 {
                // Subtle inner definition edge so all swatches (including white
                // on Tokyo Night Day) maintain identical optical diameter.
                let rim_t = smoothstep(dot_r - rim_w - 0.5, dot_r - rim_w + 0.5, dist);
                let rim_col = lerp_rgb(swatch, rim_target, rim_strength);
                let color = lerp_rgb(swatch, rim_col, rim_t * 0.72);
                blend_over(pixel, color, dot_a);
            }
        }
    }

    BitBlt(dc, rect.left, rect.top, w, h, target.dc(), 0, 0, SRCCOPY)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_registry_defaults_to_auto_and_round_trips_modes() -> Result<()> {
        let name = windows::core::HSTRING::from(format!(
            "Software\\gooosnipThemeTest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        struct Cleanup(windows::core::HSTRING);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe {
                    let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &self.0);
                }
            }
        }
        let _cleanup = Cleanup(name.clone());
        let key = PCWSTR(name.as_ptr());
        assert_eq!(ThemeMode::read_from(key)?, ThemeMode::Auto);
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Auto] {
            mode.save_to(key)?;
            assert_eq!(ThemeMode::read_from(key)?, mode);
        }
        Ok(())
    }
}
