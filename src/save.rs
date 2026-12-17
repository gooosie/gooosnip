use crate::capture::{pixel_len, CroppedImage};
use std::{
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};
use windows::{
    core::{w, Error, Result, PCWSTR, PWSTR},
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, GENERIC_WRITE, HWND},
        Graphics::Imaging::*,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        },
        UI::Controls::Dialogs::*,
    },
};

// COM initialization belongs to this thread; never move its guard elsewhere.
pub(crate) struct ComApartment(std::marker::PhantomData<std::rc::Rc<()>>);

impl ComApartment {
    pub(crate) fn initialize() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        Ok(Self(std::marker::PhantomData))
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

/// Cancellation is a normal outcome; the caller keeps the selection alive.
pub(crate) fn choose_path(owner: HWND) -> Result<Option<PathBuf>> {
    let mut filename = vec![0u16; 32768];
    let default: Vec<u16> = crate::i18n::save_default_filename()
        .encode_utf16()
        .collect();
    filename[..default.len()].copy_from_slice(&default);
    let filter: Vec<u16> = format!("{}\0*.png\0\0", crate::i18n::save_filter_label())
        .encode_utf16()
        .collect();
    let title: Vec<u16> = crate::i18n::save_dialog_title()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(filename.as_mut_ptr()),
        nMaxFile: filename.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        lpstrDefExt: w!("png"),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if !unsafe { GetSaveFileNameW(&mut dialog) }.as_bool() {
        let error = unsafe { CommDlgExtendedError() };
        return if error.0 == 0 {
            Ok(None)
        } else {
            Err(Error::new(
                E_FAIL,
                format!("Save dialog failed (0x{:08X})", error.0),
            ))
        };
    }
    let length = filename
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(filename.len());
    Ok(Some(PathBuf::from(OsString::from_wide(
        &filename[..length],
    ))))
}

/// Encode top-down BGRA with the Windows PNG codec; no external runtime.
pub(crate) fn write_png(path: &Path, image: &CroppedImage) -> Result<()> {
    if image.pixels.len() != pixel_len(image.width, image.height)? {
        return Err(Error::new(E_INVALIDARG, "Invalid BGRA buffer length"));
    }
    let _com = ComApartment::initialize()?;
    let filename: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(PCWSTR(filename.as_ptr()), GENERIC_WRITE.0)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        let mut options = None;
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.ok_or_else(|| Error::new(E_FAIL, "PNG encoder returned no frame"))?;
        frame.Initialize(options.as_ref())?;
        frame.SetSize(image.width as u32, image.height as u32)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat32bppBGRA {
            return Err(Error::new(
                E_FAIL,
                "PNG encoder does not support BGRA pixels",
            ));
        }
        frame.WritePixels(image.height as u32, image.width as u32 * 4, &image.pixels)?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::GENERIC_READ;

    #[test]
    fn png_round_trip_preserves_size_channels_and_top_down_rows() -> Result<()> {
        let path = std::env::temp_dir().join(format!(
            "gooosnip-png-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let image = CroppedImage {
            width: 2,
            height: 2,
            pixels: vec![
                0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
            ],
        };
        // Replacing a larger, unredacted image must not leave its trailing data.
        std::fs::write(&path, [0xa5; 4096]).unwrap();
        write_png(&path, &image)?;
        let result = (|| -> Result<()> {
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
            assert!(bytes.ends_with(b"IEND\xaeB\x60\x82"));
            let _com = ComApartment::initialize()?;
            let filename: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            unsafe {
                let factory: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
                let decoder = factory.CreateDecoderFromFilename(
                    PCWSTR(filename.as_ptr()),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnLoad,
                )?;
                let frame = decoder.GetFrame(0)?;
                let (mut width, mut height) = (0, 0);
                frame.GetSize(&mut width, &mut height)?;
                assert_eq!((width, height), (2, 2));
                let converter = factory.CreateFormatConverter()?;
                converter.Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )?;
                let mut pixels = vec![0; image.pixels.len()];
                converter.CopyPixels(std::ptr::null(), 8, &mut pixels)?;
                assert_eq!(pixels, image.pixels);
            }
            Ok(())
        })();
        std::fs::remove_file(&path).unwrap();
        result
    }
}
