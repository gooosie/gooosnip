//! Backend-neutral OCR boundary. All coordinates are physical pixels relative
//! to the supplied crop. Input has no Win32 handles; results own their data.
mod ffi;
mod rapid;
mod winrt;

pub use rapid::{RapidOcr, RapidOcrConfig};
use std::fmt;
pub use winrt::WinRtOcr;

#[derive(Clone, Copy)]
pub struct BgraImage<'a> {
    pub width: u32,
    pub height: u32,
    /// Tightly packed, top-down BGRA8, opaque alpha (same as CroppedImage).
    pub pixels: &'a [u8],
}

impl BgraImage<'_> {
    pub(crate) fn validate(self) -> Result<()> {
        let count = (self.width as usize).checked_mul(self.height as usize);
        let length = count.and_then(|n| n.checked_mul(4));
        if self.width == 0
            || self.height == 0
            || self.width > i32::MAX as u32
            || self.height > i32::MAX as u32
            || length != Some(self.pixels.len())
            || self.pixels.len() > i32::MAX as usize
        {
            return Err(OcrError::new(
                "image",
                "Invalid BGRA dimensions or buffer length",
            ));
        }
        if self.pixels.chunks_exact(4).any(|p| p[3] != 255) {
            return Err(OcrError::new("image", "BGRA input must have opaque alpha"));
        }
        Ok(())
    }

    fn to_rgb(self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut rgb = Vec::new();
        rgb.try_reserve_exact(self.pixels.len() / 4 * 3)
            .map_err(|e| OcrError::new("image", e.to_string()))?;
        for p in self.pixels.chunks_exact(4) {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        Ok(rgb)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextSpan {
    /// UTF-8 byte range into TextLine::text. Spaces between spans remain intact.
    pub range: std::ops::Range<usize>,
    pub confidence: Option<f32>,
    pub corners: [Point; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextLine {
    pub text: String,
    /// None for backends that do not expose a confidence score.
    pub confidence: Option<f32>,
    /// Top-left, top-right, bottom-right, bottom-left, in crop pixels.
    pub corners: [Point; 4],
    /// Character positions, when supported by the backend.
    pub spans: Vec<TextSpan>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OcrResult {
    pub backend: &'static str,
    pub width: u32,
    pub height: u32,
    pub lines: Vec<TextLine>,
}
impl OcrResult {
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Keep a backend on its owner worker thread. The interface does not require
/// Send/Sync or expose native pointers; a future backend implements this trait.
pub trait OcrBackend {
    fn name(&self) -> &'static str;
    fn recognize(&mut self, image: BgraImage<'_>) -> Result<OcrResult>;
}

#[derive(Debug)]
pub struct OcrError {
    pub stage: &'static str,
    pub message: String,
}
impl OcrError {
    pub fn new(stage: &'static str, message: impl Into<String>) -> Self {
        Self {
            stage,
            message: message.into(),
        }
    }
}
impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OCR {}: {}", self.stage, self.message)
    }
}
impl std::error::Error for OcrError {}
pub type Result<T> = std::result::Result<T, OcrError>;

/// Used by the verifier to compare Rust layouts with a C compiler + pinned SDK.
pub fn abi_layout() -> String {
    ffi::abi_layout()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rgb_conversion_preserves_channels_and_top_down_row_order() {
        let pixels = [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255];
        assert_eq!(
            BgraImage {
                width: 2,
                height: 2,
                pixels: &pixels
            }
            .to_rgb()
            .unwrap(),
            [3, 2, 1, 6, 5, 4, 9, 8, 7, 12, 11, 10]
        );
        assert_eq!(pixels[0], 1);
    }
    #[test]
    fn malformed_images_are_rejected_before_entering_native_code() {
        for (width, height, pixels) in [
            (0, 1, &[][..]),
            (2, 2, &[0u8; 4][..]),
            (u32::MAX, u32::MAX, &[][..]),
            (1, 1, &[1, 2, 3, 0][..]),
        ] {
            assert!(BgraImage {
                width,
                height,
                pixels
            }
            .to_rgb()
            .is_err());
        }
    }
    #[test]
    fn interface_accepts_another_backend_without_native_handles() {
        struct Other;
        impl OcrBackend for Other {
            fn name(&self) -> &'static str {
                "other"
            }
            fn recognize(&mut self, image: BgraImage<'_>) -> Result<OcrResult> {
                Ok(OcrResult {
                    backend: self.name(),
                    width: image.width,
                    height: image.height,
                    lines: vec![],
                })
            }
        }
        let backend: &mut dyn OcrBackend = &mut Other;
        assert_eq!(
            backend
                .recognize(BgraImage {
                    width: 1,
                    height: 1,
                    pixels: &[255; 4]
                })
                .unwrap()
                .backend,
            "other"
        );
    }
}
