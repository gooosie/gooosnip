//! The verifier uses only Windows WIC/GDI; PNG/JPEG/BMP never cross the FFI.
use gooosnip_ocr::BgraImage;
use std::{mem::size_of, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    core::{w, Error, Result, PCWSTR},
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, GENERIC_READ},
        Graphics::{Gdi::*, Imaging::*},
        System::Com::*,
    },
};

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}
impl Image {
    pub fn view(&self) -> BgraImage<'_> {
        BgraImage {
            width: self.width,
            height: self.height,
            pixels: &self.pixels,
        }
    }
    pub fn save_bmp(&self, path: &Path) -> std::io::Result<()> {
        let mut data = Vec::with_capacity(54 + self.pixels.len());
        data.extend_from_slice(b"BM");
        data.extend_from_slice(&(54u32 + self.pixels.len() as u32).to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&54u32.to_le_bytes());
        data.extend_from_slice(&40u32.to_le_bytes());
        data.extend_from_slice(&(self.width as i32).to_le_bytes());
        data.extend_from_slice(&(-(self.height as i32)).to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&32u16.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&(self.pixels.len() as u32).to_le_bytes());
        for n in [3780u32, 3780, 0, 0] {
            data.extend_from_slice(&n.to_le_bytes());
        }
        data.extend_from_slice(&self.pixels);
        std::fs::write(path, data)
    }
}
pub struct Apartment;
impl Apartment {
    pub fn initialize() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

pub fn decode(path: &Path) -> Result<Image> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let decoder = factory.CreateDecoderFromFilename(
            PCWSTR(path.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnLoad,
        )?;
        let frame = decoder.GetFrame(0)?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .filter(|n| *n > 0 && *n <= i32::MAX as usize)
            .ok_or_else(|| Error::new(E_INVALIDARG, "Image is too large or empty"))?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let mut pixels = vec![0u8; len];
        converter.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
        // Flatten straight-alpha input onto white for the opaque screenshot contract.
        for p in pixels.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for channel in &mut p[..3] {
                *channel = ((u32::from(*channel) * a + 255 * (255 - a) + 127) / 255) as u8;
            }
            p[3] = 255;
        }
        Ok(Image {
            width,
            height,
            pixels,
        })
    }
}

struct Dc(HDC);
impl Drop for Dc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}
struct Object(HGDIOBJ);
impl Drop for Object {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}
struct Selected(HDC, HGDIOBJ);
impl Selected {
    unsafe fn new(dc: HDC, object: HGDIOBJ) -> Result<Self> {
        let previous = SelectObject(dc, object);
        if previous.is_invalid() {
            return Err(Error::from_win32());
        }
        Ok(Self(dc, previous))
    }
}
impl Drop for Selected {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.0, self.1);
        }
    }
}

pub fn fixture(dark: bool, small: bool, blank: bool) -> Result<Image> {
    render_fixture(dark, small, blank, 1)
}

pub fn large_fixture() -> Result<Image> {
    render_fixture(false, false, false, 2)
}

fn render_fixture(dark: bool, small: bool, blank: bool, scale: i32) -> Result<Image> {
    let (width, height) = (900 * scale, 190 * scale);
    let dc = Dc(unsafe { CreateCompatibleDC(None) });
    if dc.0.is_invalid() {
        return Err(Error::from_win32());
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bitmap = Object(
        unsafe { CreateDIBSection(dc.0, &info, DIB_RGB_COLORS, &mut bits, None, 0)? }.into(),
    );
    if bits.is_null() {
        return Err(Error::new(E_FAIL, "Null fixture bitmap"));
    }
    let _bitmap = unsafe { Selected::new(dc.0, bitmap.0)? };
    let font = Object(
        unsafe {
            CreateFontW(
                (if small { -18 } else { -32 }) * scale,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                DEFAULT_PITCH.0 as u32,
                w!("Microsoft YaHei"),
            )
        }
        .into(),
    );
    if font.0.is_invalid() {
        return Err(Error::from_win32());
    }
    let _font = unsafe { Selected::new(dc.0, font.0)? };
    let pixels = unsafe {
        std::slice::from_raw_parts_mut(bits.cast::<u8>(), width as usize * height as usize * 4)
    };
    for p in pixels.chunks_exact_mut(4) {
        p.copy_from_slice(if dark { &[28, 28, 28, 255] } else { &[255; 4] });
    }
    if !blank {
        unsafe {
            SetBkMode(dc.0, TRANSPARENT);
            SetTextColor(
                dc.0,
                windows::Win32::Foundation::COLORREF(if dark { 0xf4f4f4 } else { 0x202020 }),
            );
            for (i, text) in ["截图文字识别测试", "Rust FFI 12345", "Hello RapidOCR 2026"]
                .iter()
                .enumerate()
            {
                let text: Vec<u16> = text.encode_utf16().collect();
                TextOutW(dc.0, 24 * scale, (18 + i as i32 * 48) * scale, &text).ok()?;
            }
            GdiFlush().ok()?;
        }
    }
    let mut pixels = pixels.to_vec();
    for p in pixels.chunks_exact_mut(4) {
        p[3] = 255;
    }
    Ok(Image {
        width: width as u32,
        height: height as u32,
        pixels,
    })
}
