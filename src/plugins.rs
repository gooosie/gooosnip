//! Self-contained per-folder plugin discovery (`plugins/<plugin-id>/plugin.json`).
//!
//! Each plugin lives in its own isolated subdirectory so users can install a
//! plugin by dropping one folder into `plugins/` and uninstall it by deleting
//! that folder—with zero cross-plugin DLL pollution and zero extra Rust crates.

use gooosnip_ocr::RapidOcrConfig;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
};

const MANIFEST_FILE: &str = "plugin.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OcrDriver {
    RapidOcr(RapidOcrConfig),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OcrPlugin {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) priority: i32,
    pub(crate) driver: OcrDriver,
}

/// Primary portable plugin directory next to `gooosnip.exe` (`<exe_dir>/plugins`).
pub(crate) fn primary_plugins_dir() -> PathBuf {
    exe_dir().join("plugins")
}

/// Discover installed OCR plugins in priority order.
///
/// Search order (higher precedence deduplicates by plugin `id`):
/// 1. `<exe_dir>/plugins/*` (portable distribution)
/// 2. `%LOCALAPPDATA%\gooosnip\plugins/*` (user-scoped plugins surviving EXE updates)
/// 3. Debug-only dev fallback (`<manifest_dir>/target/plugins/*`)
/// 4. Backward-compatibility fallback for legacy flat `ocr-assets/` directories
pub(crate) fn discover_ocr_plugins() -> Vec<OcrPlugin> {
    let mut plugin_roots = vec![primary_plugins_dir()];
    if let Some(local) = user_plugins_dir() {
        if !plugin_roots.contains(&local) {
            plugin_roots.push(local);
        }
    }
    #[cfg(debug_assertions)]
    {
        let dev_plugins = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/plugins");
        if !plugin_roots.contains(&dev_plugins) {
            plugin_roots.push(dev_plugins);
        }
    }

    #[cfg_attr(not(debug_assertions), allow(unused_mut))]
    let mut legacy_dirs = vec![exe_dir().join("ocr-assets")];
    #[cfg(debug_assertions)]
    {
        let dev_legacy = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/ocr-assets");
        if !legacy_dirs.contains(&dev_legacy) {
            legacy_dirs.push(dev_legacy);
        }
    }

    discover_in(&plugin_roots, &legacy_dirs)
}

pub(crate) fn discover_in(plugin_roots: &[PathBuf], legacy_dirs: &[PathBuf]) -> Vec<OcrPlugin> {
    let mut seen_ids = HashSet::new();
    let mut found = Vec::new();

    for root in plugin_roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subdirs.sort();

        for dir in subdirs {
            let manifest_path = dir.join(MANIFEST_FILE);
            if !manifest_path.is_file() {
                continue;
            }
            match load_ocr_plugin(&dir, &manifest_path) {
                Ok(Some(plugin)) => {
                    if seen_ids.insert(plugin.id.clone()) {
                        found.push(plugin);
                    }
                }
                Ok(None) => {
                    // Valid non-OCR plugin (e.g. future translation plugin); ignore cleanly.
                }
                Err(reason) => {
                    eprintln!(
                        "gooosnip: skipping invalid plugin {}: {reason}",
                        dir.display()
                    );
                }
            }
        }
    }

    // Legacy compatibility: if no manifest-based OCR plugin is installed,
    // recognize the classic flat `ocr-assets/` layout transparently.
    if found.is_empty() {
        for legacy in legacy_dirs {
            let config = RapidOcrConfig::legacy_default(legacy);
            if config.is_present() {
                found.push(OcrPlugin {
                    id: "ocr-rapidocr-legacy".to_string(),
                    name: "RapidOCR PP-OCRv6 Small (Legacy)".to_string(),
                    priority: 50,
                    driver: OcrDriver::RapidOcr(config),
                });
                break;
            }
        }
    }

    found.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
    found
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn user_plugins_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    if base.is_empty() {
        return None;
    }
    Some(PathBuf::from(base).join("gooosnip").join("plugins"))
}

fn load_ocr_plugin(dir: &Path, manifest_path: &Path) -> Result<Option<OcrPlugin>, String> {
    let raw = fs::read_to_string(manifest_path).map_err(|e| format!("read error: {e}"))?;
    let fields = parse_flat_json_object(&raw)?;

    let schema = fields
        .get("schema_version")
        .and_then(JsonValue::as_i64)
        .unwrap_or(1);
    if schema != 1 {
        return Err(format!("unsupported schema_version {schema}"));
    }

    let kind = required_string(&fields, "kind")?;
    if kind != "ocr" {
        return Ok(None);
    }

    let id = required_string(&fields, "id")?;
    let name = fields
        .get("name")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(id)
        .to_string();
    let priority = fields
        .get("priority")
        .and_then(JsonValue::as_i64)
        .unwrap_or(100)
        .clamp(i32::MIN as i64, i32::MAX as i64) as i32;

    let engine = required_string(&fields, "engine")?;
    let driver = match engine {
        "rapidocr" => {
            let config = RapidOcrConfig {
                library: safe_relative_file(dir, required_string(&fields, "library")?)?,
                det_model: safe_relative_file(dir, required_string(&fields, "det_model")?)?,
                rec_model: safe_relative_file(dir, required_string(&fields, "rec_model")?)?,
                dict: safe_relative_file(dir, required_string(&fields, "dict")?)?,
            };
            OcrDriver::RapidOcr(config)
        }
        other => return Err(format!("unsupported OCR engine '{other}'")),
    };

    Ok(Some(OcrPlugin {
        id: id.to_string(),
        name,
        priority,
        driver,
    }))
}

fn required_string<'a>(
    fields: &'a HashMap<String, JsonValue>,
    key: &str,
) -> Result<&'a str, String> {
    fields
        .get(key)
        .and_then(JsonValue::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("missing string field '{key}'"))
}

/// Resolve a relative file path inside `dir`, rejecting absolute paths, drive
/// prefixes, parent directory traversal (`..`), NUL bytes, and missing files.
fn safe_relative_file(dir: &Path, relative: &str) -> Result<PathBuf, String> {
    if relative.is_empty() || relative.contains('\0') {
        return Err("empty or invalid file path".to_string());
    }
    let rel = Path::new(relative);
    if rel.is_absolute() {
        return Err(format!("path must be relative: {relative}"));
    }
    for component in rel.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("path escapes plugin directory: {relative}"));
            }
        }
    }
    let full = dir.join(rel);
    if !full.is_file() {
        return Err(format!("missing asset file: {relative}"));
    }
    Ok(full)
}

#[derive(Debug)]
enum JsonValue {
    Str(String),
    Int(i64),
    Other,
}

impl JsonValue {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }
}

/// Minimal, zero-dependency RFC 8259 top-level JSON object parser.
/// Extracts top-level strings and integers while skipping nested objects/arrays
/// so forward-compatible manifest extensions never break loading.
fn parse_flat_json_object(input: &str) -> Result<HashMap<String, JsonValue>, String> {
    let trimmed = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut parser = JsonParser {
        bytes: trimmed.as_bytes(),
        pos: 0,
    };
    parser.skip_ws();
    parser.expect(b'{')?;
    let mut map = HashMap::new();
    parser.skip_ws();
    if parser.peek() == Some(b'}') {
        parser.pos += 1;
        return Ok(map);
    }
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect(b':')?;
        parser.skip_ws();
        let value = parser.parse_value()?;
        map.insert(key, value);
        parser.skip_ws();
        match parser.peek() {
            Some(b',') => {
                parser.pos += 1;
            }
            Some(b'}') => {
                parser.pos += 1;
                break;
            }
            _ => return Err("expected ',' or '}' in plugin.json".to_string()),
        }
    }
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters after JSON object".to_string());
    }
    Ok(map)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect(&mut self, expected: u8) -> Result<(), String> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected '{}'", expected as char))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "unterminated string escape".to_string())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        let ch = char::from_u32(code as u32)
                            .ok_or_else(|| "invalid unicode escape".to_string())?;
                        out.push(ch);
                    }
                    _ => return Err("invalid JSON escape sequence".to_string()),
                }
            } else if b < 0x20 {
                return Err("unescaped control character in JSON string".to_string());
            } else {
                // Copy full UTF-8 character slice cleanly.
                let start = self.pos - 1;
                let rest = std::str::from_utf8(&self.bytes[start..])
                    .map_err(|_| "invalid UTF-8 in plugin.json".to_string())?;
                let ch = rest.chars().next().unwrap();
                out.push(ch);
                self.pos = start + ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("incomplete \\u escape".to_string());
        }
        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "invalid \\u escape".to_string())?;
        self.pos += 4;
        u16::from_str_radix(hex, 16).map_err(|_| "invalid hex in \\u escape".to_string())
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        match self.peek() {
            Some(b'"') => Ok(JsonValue::Str(self.parse_string()?)),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(b't') => self.expect_literal(b"true").map(|()| JsonValue::Other),
            Some(b'f') => self.expect_literal(b"false").map(|()| JsonValue::Other),
            Some(b'n') => self.expect_literal(b"null").map(|()| JsonValue::Other),
            Some(b'{') => self.skip_nested(b'{', b'}').map(|()| JsonValue::Other),
            Some(b'[') => self.skip_nested(b'[', b']').map(|()| JsonValue::Other),
            _ => Err("unexpected JSON value".to_string()),
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut is_float = false;
        while let Some(b) = self.peek() {
            match b {
                b'0'..=b'9' => self.pos += 1,
                b'.' | b'e' | b'E' | b'+' | b'-' => {
                    is_float = true;
                    self.pos += 1;
                }
                _ => break,
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number".to_string())?;
        if is_float {
            Ok(JsonValue::Other)
        } else {
            slice
                .parse::<i64>()
                .map(JsonValue::Int)
                .map_err(|_| format!("invalid integer '{slice}'"))
        }
    }

    fn expect_literal(&mut self, literal: &[u8]) -> Result<(), String> {
        if self.bytes.get(self.pos..self.pos + literal.len()) == Some(literal) {
            self.pos += literal.len();
            Ok(())
        } else {
            Err("invalid JSON literal".to_string())
        }
    }

    fn skip_nested(&mut self, open: u8, close: u8) -> Result<(), String> {
        self.expect(open)?;
        let mut depth = 1usize;
        while depth > 0 && self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'"' => {
                    let _ = self.parse_string()?;
                }
                b if b == open => {
                    depth += 1;
                    self.pos += 1;
                }
                b if b == close => {
                    depth -= 1;
                    self.pos += 1;
                }
                _ => self.pos += 1,
            }
        }
        if depth == 0 {
            Ok(())
        } else {
            Err("unterminated nested JSON value".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "gooosnip-plugin-test-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"stub").unwrap();
    }

    #[test]
    fn discovers_manifest_plugins_by_priority_and_ignores_non_ocr_plugins() {
        let root = TempDir::new("priority");
        let plugins_dir = root.0.join("plugins");

        // 1. Small OCR plugin (priority 100)
        let small = plugins_dir.join("ocr-rapidocr-v6-small");
        for f in [
            "rapidocrlite.dll",
            "PP-OCRv6_det_small.onnx",
            "PP-OCRv6_rec_small.onnx",
            "ppocrv6_dict.txt",
        ] {
            touch(&small.join(f));
        }
        fs::write(
            small.join("plugin.json"),
            r#"{
                "schema_version": 1,
                "id": "ocr-rapidocr-v6-small",
                "name": "RapidOCR Small",
                "kind": "ocr",
                "engine": "rapidocr",
                "library": "rapidocrlite.dll",
                "det_model": "PP-OCRv6_det_small.onnx",
                "rec_model": "PP-OCRv6_rec_small.onnx",
                "dict": "ppocrv6_dict.txt",
                "priority": 100,
                "extra_nested": {"ignored": [1, 2, true]}
            }"#,
        )
        .unwrap();

        // 2. High-accuracy Server OCR plugin (priority 200)
        let server = plugins_dir.join("ocr-rapidocr-v6-server");
        for f in [
            "rapidocrlite.dll",
            "models/det_server.onnx",
            "models/rec_server.onnx",
            "models/dict.txt",
        ] {
            touch(&server.join(f));
        }
        fs::write(
            server.join("plugin.json"),
            r#"{
                "schema_version": 1,
                "id": "ocr-rapidocr-v6-server",
                "name": "RapidOCR Server",
                "kind": "ocr",
                "engine": "rapidocr",
                "library": "rapidocrlite.dll",
                "det_model": "models/det_server.onnx",
                "rec_model": "models/rec_server.onnx",
                "dict": "models/dict.txt",
                "priority": 200
            }"#,
        )
        .unwrap();

        // 3. Future translation plugin (kind = "translate") — cleanly ignored by OCR discovery.
        let translate = plugins_dir.join("translate-local");
        fs::create_dir_all(&translate).unwrap();
        fs::write(
            translate.join("plugin.json"),
            r#"{"schema_version":1,"id":"translate-local","kind":"translate","name":"Local Translate"}"#,
        )
        .unwrap();

        let found = discover_in(&[plugins_dir], &[]);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "ocr-rapidocr-v6-server");
        assert_eq!(found[1].id, "ocr-rapidocr-v6-small");
    }

    #[test]
    fn rejects_path_traversal_and_falls_back_to_legacy_ocr_assets() {
        let root = TempDir::new("traversal");
        let plugins_dir = root.0.join("plugins");
        let bad = plugins_dir.join("bad-plugin");
        fs::create_dir_all(&bad).unwrap();
        touch(&root.0.join("outside.dll"));
        fs::write(
            bad.join("plugin.json"),
            r#"{
                "schema_version": 1,
                "id": "bad",
                "kind": "ocr",
                "engine": "rapidocr",
                "library": "../../outside.dll",
                "det_model": "a.onnx",
                "rec_model": "b.onnx",
                "dict": "c.txt"
            }"#,
        )
        .unwrap();

        let legacy = root.0.join("ocr-assets");
        for f in [
            "rapidocrlite.dll",
            "PP-OCRv6_det_small.onnx",
            "PP-OCRv6_rec_small.onnx",
            "ppocrv6_dict.txt",
        ] {
            touch(&legacy.join(f));
        }

        let found = discover_in(&[plugins_dir], &[legacy]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "ocr-rapidocr-legacy");
    }
}
