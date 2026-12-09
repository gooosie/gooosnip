//! Embed the tray's artwork without an extra crate or external resource compiler.
#[path = "src/app_icon.rs"]
mod app_icon;

use std::{env, fs, path::PathBuf};

const SIZES: [usize; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/app_icon.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    assert_eq!(
        env::var("CARGO_CFG_TARGET_ENV").as_deref(),
        Ok("msvc"),
        "Build gooosnip with the Windows MSVC toolchain"
    );

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let mut resources = Vec::new();
    // The mandatory empty first header identifies a 32-bit .res file.
    resource(&mut resources, 0, 0, &[]);
    let mut group = Vec::new();
    word(&mut group, 0);
    word(&mut group, 1); // ICON, rather than CURSOR
    word(&mut group, SIZES.len() as u16);

    for (index, size) in SIZES.into_iter().enumerate() {
        let image = icon_dib(size);
        let id = index as u16 + 1;
        // GRPICONDIRENTRY: 256 is represented by a zero width/height byte.
        group.extend_from_slice(&[size as u8, size as u8, 0, 0]);
        word(&mut group, 1);
        word(&mut group, 32);
        dword(&mut group, image.len() as u32);
        word(&mut group, id);
        resource(&mut resources, 3, id, &image); // RT_ICON
    }
    resource(&mut resources, 14, 1, &group); // RT_GROUP_ICON, first application icon
    let path = out.join("gooosnip.res");
    fs::write(&path, resources).expect("write application icon resources");
    // Also link into the native test binary so Win32 can verify extraction.
    println!("cargo:rustc-link-arg={}", path.display());
}

fn word(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn dword(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn resource(bytes: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    dword(bytes, data.len() as u32);
    dword(bytes, 32); // fixed header size with ordinal type and name
    word(bytes, 0xffff);
    word(bytes, kind);
    word(bytes, 0xffff);
    word(bytes, id);
    dword(bytes, 0); // DataVersion
    word(bytes, if kind == 0 { 0 } else { 0x1030 }); // moveable, pure, discardable
    word(bytes, 0); // language-neutral
    dword(bytes, 0); // Version
    dword(bytes, 0); // Characteristics
    bytes.extend_from_slice(data);
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
}

fn icon_dib(size: usize) -> Vec<u8> {
    let pixels = app_icon::render_icon_pixels(size);
    let mask_stride = size.div_ceil(32) * 4;
    let mut dib = Vec::with_capacity(40 + pixels.len() + mask_stride * size);
    // BITMAPINFOHEADER followed by bottom-up color rows and a 1bpp AND mask.
    dword(&mut dib, 40);
    dword(&mut dib, size as u32);
    dword(&mut dib, (size * 2) as u32); // combined color/mask height
    word(&mut dib, 1);
    word(&mut dib, 32);
    dword(&mut dib, 0); // BI_RGB
    dword(&mut dib, (pixels.len() + mask_stride * size) as u32);
    for _ in 0..4 {
        dword(&mut dib, 0);
    }
    for y in (0..size).rev() {
        for pixel in pixels[y * size * 4..(y + 1) * size * 4].chunks_exact(4) {
            // ICO color pixels use straight alpha; the tray renderer returns
            // premultiplied BGRA. Windows premultiplies when loading the icon.
            let alpha = u32::from(pixel[3]);
            for channel in &pixel[..3] {
                dib.push(if alpha == 0 {
                    0
                } else {
                    ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8
                });
            }
            dib.push(pixel[3]);
        }
    }
    for y in (0..size).rev() {
        let mut row = vec![0u8; mask_stride];
        for x in 0..size {
            if pixels[(y * size + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        dib.extend_from_slice(&row);
    }
    dib
}
