use std::{mem::size_of, thread::sleep, time::Duration};
use windows::{
    core::{Error, Result},
    Win32::{
        Foundation::{GlobalFree, E_INVALIDARG, HANDLE, HGLOBAL, HWND},
        Graphics::Gdi::BITMAPINFOHEADER,
        System::{DataExchange::*, Memory::*},
    },
};

use crate::capture::{pixel_len, CroppedImage};

// CF_DIB is a predefined clipboard format; declaring its SDK value avoids
// enabling the otherwise unused Win32_System_Ole feature just for a constant.
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

pub(crate) fn copy_text(owner: HWND, text: &str) -> Result<()> {
    let bytes = encode_text(text)?;
    let memory = GlobalMemory(unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len())? });
    {
        let locked = memory.lock()?;
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), locked.pointer, bytes.len());
        }
    }
    let _clipboard = Clipboard::open(owner)?;
    unsafe {
        EmptyClipboard()?;
        SetClipboardData(CF_UNICODETEXT, HANDLE(memory.0 .0))?;
    }
    std::mem::forget(memory);
    Ok(())
}

fn encode_text(text: &str) -> Result<Vec<u8>> {
    if text.contains('\0') {
        return Err(Error::new(E_INVALIDARG, "Text contains an embedded NUL"));
    }
    // CF_UNICODETEXT is UTF-16LE with CRLF line endings and a final NUL.
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    Ok(text
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect())
}

pub fn copy_image(owner: HWND, image: &CroppedImage) -> Result<()> {
    let dib = encode_dib(image)?;
    let memory = GlobalMemory(unsafe { GlobalAlloc(GMEM_MOVEABLE, dib.len())? });
    {
        let locked = memory.lock()?;
        unsafe {
            std::ptr::copy_nonoverlapping(dib.as_ptr(), locked.pointer, dib.len());
        }
    }
    // Allocate/encode before opening; hold the system clipboard only briefly.
    let _clipboard = Clipboard::open(owner)?;
    unsafe {
        EmptyClipboard()?;
        SetClipboardData(CF_DIB, HANDLE(memory.0 .0))?;
    }
    // Ownership transfers ONLY after SetClipboardData succeeds. All earlier
    // failures free our allocation; Windows frees a successful clipboard DIB.
    std::mem::forget(memory);
    Ok(())
}

fn encode_dib(image: &CroppedImage) -> Result<Vec<u8>> {
    let pixel_bytes = pixel_len(image.width, image.height)?;
    if image.pixels.len() != pixel_bytes {
        return Err(Error::new(E_INVALIDARG, "Invalid BGRA buffer length"));
    }
    let header_size = size_of::<BITMAPINFOHEADER>();
    let total = header_size
        .checked_add(pixel_bytes)
        .ok_or_else(|| Error::new(E_INVALIDARG, "DIB allocation overflow"))?;
    let mut dib = vec![0; total];
    // CF_DIB has no BITMAPFILEHEADER. Use conventional positive-height,
    // bottom-up BI_RGB for broad clipboard compatibility. Every 32bpp row is
    // already DWORD aligned, even when the width is odd.
    dib[0..4].copy_from_slice(&(header_size as u32).to_le_bytes());
    dib[4..8].copy_from_slice(&image.width.to_le_bytes());
    dib[8..12].copy_from_slice(&image.height.to_le_bytes());
    dib[12..14].copy_from_slice(&1u16.to_le_bytes());
    dib[14..16].copy_from_slice(&32u16.to_le_bytes());
    // biCompression = BI_RGB = 0; biClrUsed = biClrImportant = 0.
    dib[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());
    let stride = image.width as usize * 4;
    for (source, target) in image
        .pixels
        .chunks_exact(stride)
        .rev()
        .zip(dib[header_size..].chunks_exact_mut(stride))
    {
        target.copy_from_slice(source);
    }
    Ok(dib)
}

struct GlobalMemory(HGLOBAL);

impl GlobalMemory {
    fn lock(&self) -> Result<LockedMemory<'_>> {
        let pointer = unsafe { GlobalLock(self.0) }.cast::<u8>();
        if pointer.is_null() {
            return Err(Error::from_win32());
        }
        Ok(LockedMemory {
            memory: self,
            pointer,
        })
    }
}

impl Drop for GlobalMemory {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalFree(self.0);
        }
    }
}

struct LockedMemory<'a> {
    memory: &'a GlobalMemory,
    pointer: *mut u8,
}

impl Drop for LockedMemory<'_> {
    fn drop(&mut self) {
        // GlobalUnlock returning zero with GetLastError == NO_ERROR means the
        // final lock was released. A zero result is not itself a failure.
        unsafe {
            let _ = GlobalUnlock(self.memory.0);
        }
    }
}

struct Clipboard;

impl Clipboard {
    fn open(owner: HWND) -> Result<Self> {
        // Other applications may briefly hold the clipboard during a capture.
        for attempt in 0..6 {
            match unsafe { OpenClipboard(owner) } {
                Ok(()) => return Ok(Self),
                Err(error) if attempt == 5 => return Err(error),
                Err(_) => sleep(Duration::from_millis(20)),
            }
        }
        unreachable!()
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_clipboard_encodes_unicode_crlf_and_a_single_terminator() {
        let bytes = encode_text("中文😀\nRust\r\nOCR").unwrap();
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(
            String::from_utf16(&units[..units.len() - 1]).unwrap(),
            "中文😀\r\nRust\r\nOCR"
        );
        assert_eq!(units.last(), Some(&0));
        assert_eq!(encode_text("").unwrap(), [0, 0]);
        assert!(encode_text("a\0b").is_err());
    }

    #[test]
    fn dib_header_and_bottom_up_rows_are_interoperable() {
        let image = CroppedImage {
            width: 1,
            height: 2,
            pixels: vec![1, 2, 3, 255, 11, 12, 13, 255],
        };
        let dib = encode_dib(&image).unwrap();
        assert_eq!(dib.len(), 48);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), 2);
        assert_eq!(&dib[12..16], &[1, 0, 32, 0]);
        assert_eq!(&dib[20..24], &[8, 0, 0, 0]);
        assert_eq!(&dib[40..], &[11, 12, 13, 255, 1, 2, 3, 255]);
    }

    #[test]
    fn malformed_pixel_input_is_rejected_before_clipboard_changes() {
        assert!(encode_dib(&CroppedImage {
            width: 2,
            height: 2,
            pixels: vec![0; 3]
        })
        .is_err());
    }
}
