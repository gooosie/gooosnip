use crate::{ffi, BgraImage, OcrBackend, OcrError, OcrResult, Point, Result, TextLine, TextSpan};
use std::{
    ffi::{c_void, CStr, CString},
    marker::PhantomData,
    mem::{size_of, MaybeUninit},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::NonNull,
    rc::Rc,
};
use windows::{
    core::{PCSTR, PCWSTR},
    Win32::{
        Foundation::{FreeLibrary, BOOL, HMODULE},
        Globalization::{
            GetACP, WideCharToMultiByte, CP_UTF8, WC_ERR_INVALID_CHARS, WC_NO_BEST_FIT_CHARS,
        },
        System::LibraryLoader::{
            GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        },
    },
};

struct Library(HMODULE);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}
struct Api {
    _library: Library,
    init: ffi::Init,
    create: ffi::Create,
    destroy: ffi::Destroy,
    recognize: ffi::Recognize,
    free: ffi::Free,
    last_error: ffi::LastError,
    query_cpu: ffi::QueryCpu,
    active_backend: ffi::ActiveBackend,
    result_words: ffi::ResultWords,
    words_free: ffi::WordsFree,
}
impl Api {
    fn load(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .map_err(|e| OcrError::new("library", format!("{}: {e}", path.display())))?;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // Only this absolute DLL and system dependencies are searched, never CWD/PATH.
        let library = Library(
            unsafe {
                LoadLibraryExW(
                    PCWSTR(wide.as_ptr()),
                    None,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            }
            .map_err(|e| OcrError::new("library", e.to_string()))?,
        );
        macro_rules! symbol {
            ($name:literal,$ty:ty) => {{
                let address =
                    unsafe { GetProcAddress(library.0, PCSTR(concat!($name, "\0").as_ptr())) }
                        .ok_or_else(|| OcrError::new("ABI", concat!("Missing symbol: ", $name)))?;
                // Every concrete signature is copied from the pinned C header.
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(address) }
            }};
        }
        Ok(Self {
            init: symbol!("rpocr_options_init_ex", ffi::Init),
            create: symbol!("rpocr_create", ffi::Create),
            destroy: symbol!("rpocr_destroy", ffi::Destroy),
            recognize: symbol!("rpocr_recognize", ffi::Recognize),
            free: symbol!("rpocr_result_free", ffi::Free),
            last_error: symbol!("rpocr_last_error", ffi::LastError),
            query_cpu: symbol!("rpocr_query_cpu_info", ffi::QueryCpu),
            active_backend: symbol!("rpocr_active_backend", ffi::ActiveBackend),
            result_words: symbol!("rpocr_result_words", ffi::ResultWords),
            words_free: symbol!("rpocr_words_free", ffi::WordsFree),
            _library: library,
        })
    }
    fn error(&self, stage: &'static str, status: i32) -> OcrError {
        // Copy the thread-local error before another C call can overwrite it.
        let p = unsafe { (self.last_error)() };
        let message = if p.is_null() {
            String::from("No native error message")
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        };
        OcrError::new(stage, format!("native status {status}: {message}"))
    }
}

/// The native engine is deliberately !Send and !Sync. Create/use/drop it on a
/// dedicated worker; send owned pixels and Rust results through your channel.
pub struct RapidOcr {
    api: Api,
    handle: NonNull<c_void>,
    _owner_thread: PhantomData<Rc<()>>,
}
const REQUIRED_ASSETS: [&str; 4] = [
    "rapidocrlite.dll",
    "PP-OCRv6_det_small.onnx",
    "PP-OCRv6_rec_small.onnx",
    "ppocrv6_dict.txt",
];

/// Concrete file paths for a RapidOCR plugin pack (allows swapping Small,
/// Server, or multilingual models via `plugin.json` without recompiling).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RapidOcrConfig {
    pub library: PathBuf,
    pub det_model: PathBuf,
    pub rec_model: PathBuf,
    pub dict: PathBuf,
}

impl RapidOcrConfig {
    /// Legacy flat-folder layout (`ocr-assets/`).
    pub fn legacy_default(assets: &Path) -> Self {
        Self {
            library: assets.join(REQUIRED_ASSETS[0]),
            det_model: assets.join(REQUIRED_ASSETS[1]),
            rec_model: assets.join(REQUIRED_ASSETS[2]),
            dict: assets.join(REQUIRED_ASSETS[3]),
        }
    }

    pub fn is_present(&self) -> bool {
        self.library.is_file()
            && self.det_model.is_file()
            && self.rec_model.is_file()
            && self.dict.is_file()
    }
}

impl RapidOcr {
    /// Returns true when the legacy flat RapidOCR asset folder is present on disk.
    pub fn is_present(assets: &Path) -> bool {
        RapidOcrConfig::legacy_default(assets).is_present()
    }

    pub fn load(assets: &Path) -> Result<Self> {
        Self::load_config(&RapidOcrConfig::legacy_default(assets))
    }

    pub fn load_config(config: &RapidOcrConfig) -> Result<Self> {
        let api = Api::load(&config.library)?;
        let path = |file: &Path| -> Result<CString> {
            let canonical = file
                .canonicalize()
                .map_err(|e| OcrError::new("model", format!("{}: {e}", file.display())))?;
            // This SDK uses narrow std::ifstream, which reads the process ANSI
            // code page on Windows. Passing UTF-8 breaks Chinese paths on CP936.
            let text = canonical
                .to_str()
                .ok_or_else(|| OcrError::new("model", "Model path is not Unicode"))?;
            let text = if let Some(unc) = text.strip_prefix("\\\\?\\UNC\\") {
                format!("\\\\{unc}")
            } else {
                text.strip_prefix("\\\\?\\").unwrap_or(text).to_owned()
            };
            native_path(&text)
        };
        let det = path(&config.det_model)?;
        let rec = path(&config.rec_model)?;
        let dict = path(&config.dict)?;
        let mut options = MaybeUninit::<ffi::Options>::zeroed();
        unsafe {
            (api.init)(options.as_mut_ptr(), size_of::<ffi::Options>());
        }
        let mut options = unsafe { options.assume_init() };
        options.backend = 0; // CPU; no Vulkan initialization or GPU runtime.
        options.model_type = 1; // PP-OCR, not the unrelated experimental lite model.
        options.use_cls = 0;
        options.cls_model = std::ptr::null();
        options.rec_fast_mode = 0; // Exact path for the first accuracy baseline.
        options.det_limit_type = 0; // Limit long side; do not enlarge every tiny crop to a page.
        options.det_limit_side_len = 1280;
        let handle = NonNull::new(unsafe {
            (api.create)(det.as_ptr(), rec.as_ptr(), dict.as_ptr(), &options)
        })
        .ok_or_else(|| api.error("initialize", -1))?;
        let engine = Self {
            api,
            handle,
            _owner_thread: PhantomData,
        };
        if unsafe { (engine.api.active_backend)(engine.handle.as_ptr()) } != 0 {
            return Err(OcrError::new("initialize", "Expected CPU backend"));
        }
        Ok(engine)
    }
    pub fn cpu_info(&self) -> String {
        let mut info = ffi::CpuInfo::default();
        unsafe {
            (self.api.query_cpu)(&mut info);
        }
        let isa: Vec<u8> = info
            .active_isa
            .iter()
            .take_while(|b| **b != 0)
            .map(|b| *b as u8)
            .collect();
        format!(
            "{}; {} native threads",
            String::from_utf8_lossy(&isa),
            info.threads
        )
    }
}

fn native_path(text: &str) -> Result<CString> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let cp = unsafe { GetACP() };
    let flags = if cp == CP_UTF8 {
        WC_ERR_INVALID_CHARS
    } else {
        WC_NO_BEST_FIT_CHARS
    };
    let mut replaced = BOOL(0);
    let used_default = if cp == CP_UTF8 {
        None
    } else {
        Some(&mut replaced as *mut BOOL)
    };
    let count = unsafe { WideCharToMultiByte(cp, flags, &wide, None, None, used_default) };
    if count == 0 {
        return Err(OcrError::new("model", "Cannot encode model path"));
    }
    let mut bytes = vec![0u8; count as usize];
    let count =
        unsafe { WideCharToMultiByte(cp, flags, &wide, Some(&mut bytes), None, used_default) };
    if count == 0 || replaced.as_bool() {
        return Err(OcrError::new("model", "Native SDK cannot represent this path in the Windows code page; place OCR assets in an ASCII path"));
    }
    CString::new(bytes).map_err(|e| OcrError::new("model", e.to_string()))
}
impl Drop for RapidOcr {
    fn drop(&mut self) {
        unsafe {
            (self.api.destroy)(self.handle.as_ptr());
        }
    }
}
struct OutputGuard<'a> {
    value: ffi::Output,
    api: &'a Api,
}
struct WordsGuard<'a> {
    value: ffi::Words,
    api: &'a Api,
}
impl Drop for WordsGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.api.words_free)(&mut self.value);
        }
    }
}
impl Drop for OutputGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.api.free)(&mut self.value);
        }
    }
}
impl OcrBackend for RapidOcr {
    fn name(&self) -> &'static str {
        "rapidocrlite-5.0.0a17/pp-ocrv6-small/cpu"
    }
    fn recognize(&mut self, image: BgraImage<'_>) -> Result<OcrResult> {
        let rgb = image.to_rgb()?;
        let input = ffi::Image {
            width: image.width as i32,
            height: image.height as i32,
            rgb: rgb.as_ptr(),
        };
        let mut output = OutputGuard {
            value: ffi::Output::default(),
            api: &self.api,
        };
        // RGB stays alive for this synchronous call. Output is freed even when
        // recognition or UTF-8 validation fails; no native allocation escapes.
        let status =
            unsafe { (self.api.recognize)(self.handle.as_ptr(), &input, &mut output.value) };
        if status != 0 {
            return Err(self.api.error("recognize", status));
        }
        let raw = if output.value.count == 0 {
            &[][..]
        } else {
            if output.value.items.is_null()
                || output.value.count > isize::MAX as usize / size_of::<ffi::TextBox>()
            {
                return Err(OcrError::new("result", "Invalid native result array"));
            }
            unsafe { std::slice::from_raw_parts(output.value.items, output.value.count) }
        };
        let mut lines = Vec::with_capacity(raw.len());
        for (index, line) in raw.iter().enumerate() {
            if line.text.is_null()
                || !line.confidence.is_finite()
                || !(0.0..=1.0).contains(&line.confidence)
                || line
                    .corners
                    .iter()
                    .any(|p| !p.x.is_finite() || !p.y.is_finite())
            {
                return Err(OcrError::new(
                    "result",
                    "Invalid native text, confidence or coordinates",
                ));
            }
            let text = unsafe { CStr::from_ptr(line.text) }
                .to_str()
                .map_err(|e| OcrError::new("result", e.to_string()))?
                .to_owned();
            let mut words = WordsGuard {
                value: ffi::Words::default(),
                api: &self.api,
            };
            let status =
                unsafe { (self.api.result_words)(&output.value, index, 1, &mut words.value) };
            if status != 0 {
                return Err(self.api.error("characters", status));
            }
            let items = if words.value.count == 0 {
                &[][..]
            } else {
                if words.value.items.is_null()
                    || words.value.count > isize::MAX as usize / size_of::<ffi::Word>()
                {
                    return Err(OcrError::new("result", "Invalid character array"));
                }
                unsafe { std::slice::from_raw_parts(words.value.items, words.value.count) }
            };
            let mut spans = Vec::with_capacity(items.len());
            let mut offset = 0;
            for word in items {
                if word.text.is_null()
                    || !word.confidence.is_finite()
                    || !(0.0..=1.0).contains(&word.confidence)
                    || word
                        .corners
                        .iter()
                        .any(|p| !p.x.is_finite() || !p.y.is_finite())
                {
                    return Err(OcrError::new("result", "Invalid character data"));
                }
                let symbol = unsafe { CStr::from_ptr(word.text) }
                    .to_str()
                    .map_err(|e| OcrError::new("result", e.to_string()))?;
                if symbol.is_empty() {
                    continue;
                }
                let start = text[offset..]
                    .find(symbol)
                    .map(|n| offset + n)
                    .ok_or_else(|| {
                        OcrError::new("result", "Character text did not match recognized line")
                    })?;
                let end = start + symbol.len();
                spans.push(TextSpan {
                    range: start..end,
                    confidence: Some(word.confidence as f32),
                    corners: word.corners.map(|p| Point { x: p.x, y: p.y }),
                });
                offset = end;
            }
            lines.push(TextLine {
                text,
                confidence: Some(line.confidence),
                corners: line.corners.map(|p| Point { x: p.x, y: p.y }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Requires checksum-pinned native assets; run scripts/verify.ps1"]
    fn native_model_errors_can_be_read_and_valid_calls_still_work() {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/ocr-assets");
        let api = Api::load(&assets.join("rapidocrlite.dll")).unwrap();
        let missing = CString::new("gooosnip-deliberately-missing-model.onnx").unwrap();
        for _ in 0..4 {
            let handle = unsafe {
                (api.create)(
                    missing.as_ptr(),
                    missing.as_ptr(),
                    missing.as_ptr(),
                    std::ptr::null(),
                )
            };
            if !handle.is_null() {
                unsafe {
                    (api.destroy)(handle);
                }
                panic!("A missing model unexpectedly loaded");
            }
            assert!(api.error("initialize", -1).message.contains("cannot open"));
        }
        drop(api);
        let mut engine = RapidOcr::load(&assets).unwrap();
        let pixels = vec![255u8; 32 * 32 * 4];
        let owned = engine
            .recognize(BgraImage {
                width: 32,
                height: 32,
                pixels: &pixels,
            })
            .unwrap();
        drop(engine);
        assert!(owned.lines.is_empty());
    }
}
