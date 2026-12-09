//! Windows built-in WinRT OCR fallback (`Windows.Media.Ocr.OcrEngine`).
//!
//! Used automatically when the optional RapidOCR plugin pack (`ocr-assets`) is
//! not installed or fails to load. Requires zero external DLLs or model files.

use crate::{BgraImage, OcrBackend, OcrError, OcrResult, Point, Result, TextLine, TextSpan};
use std::{marker::PhantomData, rc::Rc};
use windows::{
    core::HSTRING,
    Globalization::Language,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Security::Cryptography::CryptographicBuffer,
    Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED},
};

struct MtaCom(bool);
impl MtaCom {
    fn init() -> Self {
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self(ok)
    }
}
impl Drop for MtaCom {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Windows native OCR engine. Must live on its owner worker thread.
pub struct WinRtOcr {
    _com: MtaCom,
    engine: OcrEngine,
    _owner_thread: PhantomData<Rc<()>>,
}

impl WinRtOcr {
    /// Fast probe used to decide whether the OCR toolbar button should be shown
    /// when the external RapidOCR plugin pack is not present.
    pub fn is_available() -> bool {
        select_engine().is_ok()
    }

    pub fn new() -> Result<Self> {
        let com = MtaCom::init();
        let engine = select_engine()?;
        Ok(Self {
            _com: com,
            engine,
            _owner_thread: PhantomData,
        })
    }
}

fn select_engine() -> Result<OcrEngine> {
    // Prefer Simplified Chinese when installed, then user profile languages,
    // then Traditional Chinese / English / any installed Windows OCR pack.
    for tag in ["zh-Hans-CN", "zh-Hans", "zh-CN"] {
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) {
            if OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
                if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                    return Ok(engine);
                }
            }
        }
    }
    if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(engine);
    }
    if let Ok(languages) = OcrEngine::AvailableRecognizerLanguages() {
        let count = languages.Size().unwrap_or(0);
        for index in 0..count {
            if let Ok(lang) = languages.GetAt(index) {
                if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                    return Ok(engine);
                }
            }
        }
    }
    Err(OcrError::new("initialize", "系统未安装 Windows OCR 语言包"))
}

impl OcrBackend for WinRtOcr {
    fn name(&self) -> &'static str {
        "windows-winrt-ocr"
    }

    fn recognize(&mut self, image: BgraImage<'_>) -> Result<OcrResult> {
        image.validate()?;
        let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096).max(64);
        if image.width > max_dim || image.height > max_dim {
            return Err(OcrError::new(
                "image",
                format!("图片尺寸超过系统 OCR 上限 ({max_dim} px)"),
            ));
        }

        // Small UI screenshots recognize far more accurately with 2x bilinear
        // upscaling plus a clean edge-replicated border pad.
        let scale = if (image.width < 320 || image.height < 140)
            && image.width * 2 + 24 <= max_dim
            && image.height * 2 + 24 <= max_dim
        {
            2u32
        } else {
            1u32
        };
        let pad = if image.width * scale + 24 <= max_dim && image.height * scale + 24 <= max_dim {
            12u32
        } else {
            0u32
        };
        let (buf_w, buf_h, pixels) = prepare_bgra(image, scale, pad)?;

        let ibuffer = CryptographicBuffer::CreateFromByteArray(&pixels)
            .map_err(|e| OcrError::new("image", e.to_string()))?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &ibuffer,
            BitmapPixelFormat::Bgra8,
            buf_w as i32,
            buf_h as i32,
        )
        .map_err(|e| OcrError::new("image", e.to_string()))?;

        let async_op = self
            .engine
            .RecognizeAsync(&bitmap)
            .map_err(|e| OcrError::new("recognize", e.to_string()))?;
        let result = async_op
            .get()
            .map_err(|e| OcrError::new("recognize", e.to_string()))?;

        let raw_lines = result
            .Lines()
            .map_err(|e| OcrError::new("result", e.to_string()))?;
        let line_count = raw_lines.Size().unwrap_or(0);
        let inv_scale = 1.0 / scale as f32;
        let pad_f = pad as f32;
        let max_x = image.width as f32;
        let max_y = image.height as f32;

        let mut lines = Vec::with_capacity(line_count as usize);
        for li in 0..line_count {
            let Ok(raw_line) = raw_lines.GetAt(li) else {
                continue;
            };
            let Ok(raw_words) = raw_line.Words() else {
                continue;
            };
            let word_count = raw_words.Size().unwrap_or(0);
            let mut text = String::new();
            let mut spans = Vec::with_capacity(word_count as usize);
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut line_max_x = f32::NEG_INFINITY;
            let mut line_max_y = f32::NEG_INFINITY;

            for wi in 0..word_count {
                let Ok(word) = raw_words.GetAt(wi) else {
                    continue;
                };
                let Ok(word_hstr) = word.Text() else {
                    continue;
                };
                let word_text = word_hstr.to_string_lossy();
                if word_text.is_empty() {
                    continue;
                }
                let Ok(rect) = word.BoundingRect() else {
                    continue;
                };
                if !rect.X.is_finite()
                    || !rect.Y.is_finite()
                    || !rect.Width.is_finite()
                    || !rect.Height.is_finite()
                    || rect.Width <= 0.0
                    || rect.Height <= 0.0
                {
                    continue;
                }

                if needs_space_between(&text, &word_text) {
                    text.push(' ');
                }
                let start = text.len();
                text.push_str(&word_text);
                let end = text.len();

                let x0 = ((rect.X - pad_f) * inv_scale).clamp(0.0, max_x);
                let y0 = ((rect.Y - pad_f) * inv_scale).clamp(0.0, max_y);
                let x1 = ((rect.X + rect.Width - pad_f) * inv_scale).clamp(x0, max_x);
                let y1 = ((rect.Y + rect.Height - pad_f) * inv_scale).clamp(y0, max_y);
                min_x = min_x.min(x0);
                min_y = min_y.min(y0);
                line_max_x = line_max_x.max(x1);
                line_max_y = line_max_y.max(y1);

                spans.push(TextSpan {
                    range: start..end,
                    confidence: None,
                    corners: rect_corners(x0, y0, x1, y1),
                });
            }

            if text.is_empty() || !min_x.is_finite() {
                continue;
            }
            lines.push(TextLine {
                text,
                confidence: None,
                corners: rect_corners(min_x, min_y, line_max_x, line_max_y),
                spans,
            });
        }

        Ok(OcrResult {
            backend: self.name(),
            width: image.width,
            height: image.height,
            lines,
        })
    }
}

fn rect_corners(x0: f32, y0: f32, x1: f32, y1: f32) -> [Point; 4] {
    [
        Point { x: x0, y: y0 },
        Point { x: x1, y: y0 },
        Point { x: x1, y: y1 },
        Point { x: x0, y: y1 },
    ]
}

fn is_cjk_or_fullwidth(c: char) -> bool {
    matches!(
        c as u32,
        0x2E80..=0x2EFF
            | 0x3000..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
    )
}

/// WinRT OCR inserts spaces between every Chinese character (`"截 图 识 别"`).
/// Strip redundant spaces between CJK/fullwidth tokens while preserving spaces
/// between Latin/ASCII words and numbers.
fn needs_space_between(prev: &str, next: &str) -> bool {
    let (Some(last), Some(first)) = (prev.chars().last(), next.chars().next()) else {
        return false;
    };
    if last.is_whitespace() || first.is_whitespace() {
        return false;
    }
    !(is_cjk_or_fullwidth(last) && is_cjk_or_fullwidth(first))
}

/// Optional 2x bilinear upscale + edge-replicated padding in BGRA8.
fn prepare_bgra(image: BgraImage<'_>, scale: u32, pad: u32) -> Result<(u32, u32, Vec<u8>)> {
    let scaled_w = image.width * scale;
    let scaled_h = image.height * scale;
    let out_w = scaled_w + pad * 2;
    let out_h = scaled_h + pad * 2;
    let total = (out_w as usize)
        .checked_mul(out_h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| OcrError::new("image", "Upscaled OCR buffer overflow"))?;
    let mut out = vec![255u8; total];
    let src_w = image.width as usize;
    let src_h = image.height as usize;

    let sample = |sx: f32, sy: f32| -> [u8; 4] {
        let sx = sx.clamp(0.0, (src_w - 1) as f32);
        let sy = sy.clamp(0.0, (src_h - 1) as f32);
        let x0 = sx.floor() as usize;
        let y0 = sy.floor() as usize;
        let x1 = (x0 + 1).min(src_w - 1);
        let y1 = (y0 + 1).min(src_h - 1);
        let fx = sx - x0 as f32;
        let fy = sy - y0 as f32;
        let p = |x: usize, y: usize| -> &[u8] {
            let off = (y * src_w + x) * 4;
            &image.pixels[off..off + 4]
        };
        let (p00, p10, p01, p11) = (p(x0, y0), p(x1, y0), p(x0, y1), p(x1, y1));
        let mut res = [255u8; 4];
        for c in 0..3 {
            let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
            let bot = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
            res[c] = (top * (1.0 - fy) + bot * fy + 0.5).clamp(0.0, 255.0) as u8;
        }
        res
    };

    for oy in 0..out_h {
        let sy_scaled = oy.saturating_sub(pad).min(scaled_h - 1);
        let sy = (sy_scaled as f32 + 0.5) / scale as f32 - 0.5;
        let row_off = (oy as usize) * (out_w as usize) * 4;
        for ox in 0..out_w {
            let sx_scaled = ox.saturating_sub(pad).min(scaled_w - 1);
            let sx = (sx_scaled as f32 + 0.5) / scale as f32 - 0.5;
            let off = row_off + (ox as usize) * 4;
            let px = if scale == 1 {
                let soff = (sy_scaled as usize * src_w + sx_scaled as usize) * 4;
                [
                    image.pixels[soff],
                    image.pixels[soff + 1],
                    image.pixels[soff + 2],
                    255,
                ]
            } else {
                sample(sx, sy)
            };
            out[off..off + 4].copy_from_slice(&px);
        }
    }
    Ok((out_w, out_h, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_space_joining_strips_between_hanzi_and_preserves_latin_spaces() {
        assert!(!needs_space_between("截", "图"));
        assert!(!needs_space_between("识别", "。"));
        assert!(needs_space_between("Hello", "World"));
        assert!(needs_space_between("Rust", "2026"));
        assert!(needs_space_between("中文", "Test"));
        assert!(needs_space_between("Test", "中文"));
    }

    #[test]
    fn winrt_ocr_smoke_when_system_language_pack_is_installed() {
        if !WinRtOcr::is_available() {
            return;
        }
        let mut engine = WinRtOcr::new().expect("available WinRT OCR should initialize");
        let pixels = vec![255u8; 64 * 32 * 4];
        let result = engine
            .recognize(BgraImage {
                width: 64,
                height: 32,
                pixels: &pixels,
            })
            .expect("blank image should succeed");
        assert_eq!(result.backend, "windows-winrt-ocr");
        assert_eq!((result.width, result.height), (64, 32));
        assert!(result.lines.is_empty());
    }
}
