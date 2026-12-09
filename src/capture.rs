use std::{ffi::c_void, mem::size_of, ptr::NonNull};
use windows::{
    core::{Error, Result},
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, HWND, RECT},
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        },
    },
};

/// The pixel-processing boundary: tightly packed, top-down BGRA8, alpha = 255.
/// Row stride is width * 4. This type owns no Win32 handles.
#[derive(Debug)]
pub struct CroppedImage {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

pub struct CapturedScreen {
    /// Physical virtual-desktop origin (may be negative).
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub(crate) bitmap: Bitmap,
    pub pixels: Vec<u8>,
}

impl CapturedScreen {
    pub fn capture() -> Result<Self> {
        let (x, y, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        let length = pixel_len(width, height)?;
        let screen = DesktopDc::new()?;
        let mut memory = MemoryDc::new()?;
        let (bitmap, bits) = Bitmap::new(width, height)?;
        {
            let target = memory.select(&bitmap)?;
            unsafe {
                BitBlt(
                    target.dc(),
                    0,
                    0,
                    width,
                    height,
                    screen.0,
                    x,
                    y,
                    SRCCOPY | CAPTUREBLT,
                )?;
                // Synchronize batched GDI writes before the CPU reads DIB memory.
                GdiFlush().ok()?;
            }
        }
        let mut pixels = unsafe { std::slice::from_raw_parts(bits.as_ptr(), length) }.to_vec();
        // BI_RGB screen captures do not define the fourth byte. Normalize it for
        // pixel consumers and clipboard readers that interpret it as alpha.
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        Ok(Self {
            x,
            y,
            width,
            height,
            bitmap,
            pixels,
        })
    }

    /// rect is in screenshot/overlay client pixels, with exclusive right/bottom.
    /// Desktop coordinates must first subtract (self.x, self.y).
    pub fn crop(&self, rect: RECT) -> Result<CroppedImage> {
        crop_pixels(self.width, self.height, &self.pixels, rect)
    }
}

fn crop_pixels(width: i32, height: i32, pixels: &[u8], rect: RECT) -> Result<CroppedImage> {
    if pixels.len() != pixel_len(width, height)? {
        return Err(Error::new(E_INVALIDARG, "Invalid BGRA buffer length"));
    }
    let left = rect.left.clamp(0, width);
    let top = rect.top.clamp(0, height);
    let right = rect.right.clamp(0, width);
    let bottom = rect.bottom.clamp(0, height);
    let cropped_width = right - left;
    let cropped_height = bottom - top;
    let mut output = vec![0; pixel_len(cropped_width, cropped_height)?];
    let source_stride = width as usize * 4;
    let target_stride = cropped_width as usize * 4;
    for (row, target) in output.chunks_exact_mut(target_stride).enumerate() {
        let start = (top as usize + row) * source_stride + left as usize * 4;
        target.copy_from_slice(&pixels[start..start + target_stride]);
    }
    Ok(CroppedImage {
        width: cropped_width,
        height: cropped_height,
        pixels: output,
    })
}

pub(crate) fn pixel_len(width: i32, height: i32) -> Result<usize> {
    if width <= 0 || height <= 0 {
        return Err(Error::new(
            E_INVALIDARG,
            "Image dimensions must be positive",
        ));
    }
    // biSizeImage is a DWORD, even on a 64-bit process.
    let length = (width as u32)
        .checked_mul(height as u32)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| Error::new(E_INVALIDARG, "Image is too large for a DIB"))?;
    if u64::from(length) > isize::MAX as u64 {
        return Err(Error::new(
            E_INVALIDARG,
            "Image exceeds addressable slice size",
        ));
    }
    Ok(length as usize)
}

pub(crate) fn top_down_header(width: i32, height: i32) -> Result<BITMAPINFOHEADER> {
    let length = pixel_len(width, height)?;
    Ok(BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: length as u32,
        ..Default::default()
    })
}

pub(crate) struct Bitmap(HBITMAP);

impl Bitmap {
    pub(crate) fn handle(&self) -> HBITMAP {
        self.0
    }

    /// The returned pointer is valid only while the Bitmap lives. Never read it
    /// until GDI has finished writing (GdiFlush), or while GDI is using it.
    pub(crate) fn new(width: i32, height: i32) -> Result<(Self, NonNull<u8>)> {
        let info = BITMAPINFO {
            bmiHeader: top_down_header(width, height)?,
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap =
            Self(unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)? });
        let bits = NonNull::new(bits.cast::<u8>())
            .ok_or_else(|| Error::new(E_FAIL, "CreateDIBSection returned no pixel memory"))?;
        Ok((bitmap, bits))
    }

    pub(crate) fn dimmed(screen: &CapturedScreen) -> Result<Self> {
        let (bitmap, bits) = Self::new(screen.width, screen.height)?;
        let output = unsafe { std::slice::from_raw_parts_mut(bits.as_ptr(), screen.pixels.len()) };
        for (source, target) in screen
            .pixels
            .chunks_exact(4)
            .zip(output.chunks_exact_mut(4))
        {
            target.copy_from_slice(&[source[0] / 2, source[1] / 2, source[2] / 2, 255]);
        }
        Ok(bitmap)
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

pub(crate) struct MemoryDc(HDC);

impl MemoryDc {
    pub(crate) fn new() -> Result<Self> {
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return Err(Error::from_win32());
        }
        Ok(Self(dc))
    }

    pub(crate) fn select<'a>(&'a mut self, bitmap: &'a Bitmap) -> Result<SelectedBitmap<'a>> {
        let previous = unsafe { SelectObject(self.0, bitmap.0) };
        if previous.is_invalid() || previous.0 as isize == -1 {
            return Err(Error::new(E_FAIL, "SelectObject failed"));
        }
        Ok(SelectedBitmap {
            dc: self,
            previous,
            _bitmap: bitmap,
        })
    }
}

impl Drop for MemoryDc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

// Borrows both owners so neither can be destroyed before the old bitmap is
// restored. Exclusive DC access also prevents out-of-order nested selections.
pub(crate) struct SelectedBitmap<'a> {
    dc: &'a mut MemoryDc,
    previous: HGDIOBJ,
    _bitmap: &'a Bitmap,
}

impl SelectedBitmap<'_> {
    pub(crate) fn dc(&self) -> HDC {
        self.dc.0
    }
}

impl Drop for SelectedBitmap<'_> {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc.0, self.previous);
        }
    }
}

struct DesktopDc(HDC);

impl DesktopDc {
    fn new() -> Result<Self> {
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() {
            return Err(Error::from_win32());
        }
        Ok(Self(dc))
    }
}

impl Drop for DesktopDc {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(HWND::default(), self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        (0..12).flat_map(|i| [i, i + 20, i + 40, 255]).collect()
    }

    #[test]
    fn crop_preserves_channels_row_order_and_exclusive_bounds() {
        let image = crop_pixels(
            4,
            3,
            &fixture(),
            RECT {
                left: 1,
                top: 1,
                right: 3,
                bottom: 3,
            },
        )
        .unwrap();
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(
            image.pixels,
            [5, 6, 9, 10]
                .into_iter()
                .flat_map(|i| [i, i + 20, i + 40, 255])
                .collect::<Vec<u8>>()
        );
    }

    #[test]
    fn crop_clamps_to_screen_edges() {
        let image = crop_pixels(
            4,
            3,
            &fixture(),
            RECT {
                left: -20,
                top: -1,
                right: 9,
                bottom: 7,
            },
        )
        .unwrap();
        assert_eq!((image.width, image.height), (4, 3));
        assert_eq!(image.pixels, fixture());
    }

    #[test]
    fn invalid_dimensions_buffers_and_empty_crops_are_rejected() {
        assert!(pixel_len(i32::MAX, i32::MAX).is_err());
        assert!(pixel_len(0, 3).is_err());
        assert!(crop_pixels(4, 3, &[0; 4], RECT::default()).is_err());
        assert!(crop_pixels(
            4,
            3,
            &fixture(),
            RECT {
                left: 3,
                top: 0,
                right: 2,
                bottom: 2
            }
        )
        .is_err());
    }
}
