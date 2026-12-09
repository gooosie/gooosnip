<div align="center">

# gooosnip

**A fast, lightweight Windows screenshot tool with annotations, inline offline OCR, and always-on-top pinning.**

English | [简体中文](README.zh-CN.md)

</div>

![gooosnip Preview](docs/preview-en.png)

## Features

- **Instant Capture & Window Snapping** — Press `Alt+F1` (or click the tray icon) to freeze the screen. Click to snap to any window, or drag freely to select a custom area. Supports multi-monitor setups and high-DPI displays.
- **Clean Annotations** — Draw rectangles, arrows, freehand strokes, and crisp text directly on your capture. Every mark can be selected, moved, resized, re-edited, or undone (`Ctrl+Z`).
- **Inline Offline OCR** — Press `O` (or click the OCR icon) to recognize text right inside the capture frame—no pop-up window needed. Drag to select characters, double-click a line, or copy everything and paste immediately (`Ctrl+V`). Works completely offline.
- **Pin to Screen** — Float any capture as a borderless, always-on-top reference image with soft shadows. Drag across monitors and double-click (or press `Esc`) to dismiss.
- **Light & Dark Themes** — Automatically follows your Windows theme with **Tokyo Night Day** (light) and **Tokyo Night** (dark).
- **Auto System Language** — Follows your Windows display language: English, Simplified Chinese, Traditional Chinese, Japanese, and Korean (defaults to English).
- **Minimal & Portable** — Single-folder portable app with zero runtime dependencies. Lives quietly in the system tray with customizable global shortcuts and optional launch-at-startup.

---

## Quick Usage & Shortcuts

Launch `gooosnip.exe` and it will sit in the Windows system tray. Right-click the tray icon for **Shortcut Settings**, **Launch at Startup**, or **Exit**.

### Capture & Annotation

| Action | Shortcut / Gesture |
| --- | --- |
| Start capture | `Alt+F1` (default) or left-click tray icon |
| Snap window / Free select | Click a window / Drag any region |
| Rectangle / Arrow / Pen / Text / Select | `R` / `A` / `P` / `T` / `V` |
| Undo / Delete selected mark | `Ctrl+Z` / `Delete` |
| Nudge selected mark | Arrow keys (`Shift` for 10 px) |
| Copy screenshot & exit | `Enter` / `Ctrl+C` / Double-click inside selection |
| Save as PNG | `Ctrl+S` |
| Extract text (OCR) | `O` |
| Cancel current step / Exit | `Esc` (or right-click to exit) |

### Inline OCR Mode

| Action | Shortcut / Gesture |
| --- | --- |
| Select text / Select line / Select all | Drag / Double-click line / `Ctrl+A` |
| Copy selected (or all) text & exit | Click **Copy** / `Ctrl+C` / `Enter` |
| Return to screenshot selection | `Esc` / `O` / Click outside selection |

---

## Portable OCR Plugin

The portable release ships with an offline high-accuracy OCR plugin in `plugins/ocr-rapidocr-v6-small/`.

- **Remove it anytime**: Deleting the plugin folder makes `gooosnip` fall back to built-in Windows OCR automatically (if available).
- **No extra installs**: Does not require Python, .NET, or external runtimes.

---

## Build from Source

Requires Windows 10/11 (x64), [Rust](https://www.rust-lang.org/), and Visual Studio Build Tools (Desktop development with C++).

```powershell
# Download and verify offline OCR plugin assets (first time only)
.\ocr\scripts\setup.ps1

# Run tests and build release binary
cargo test --workspace --locked
cargo build --locked --release

# Create portable ZIP and SHA256 checksum in dist/
.\scripts\package.ps1
```

For full native OCR verification (including C/Rust ABI layout and Unicode path tests), run `.\ocr\scripts\verify.ps1`.

## License

gooosnip is licensed under the [MIT License](LICENSE). Third-party software,
OCR models and dictionaries retain their own licenses; see
[third-party notices](THIRD_PARTY_NOTICES.md).

## Project Layout

```text
.
├── Cargo.toml
├── LICENSE
├── THIRD_PARTY_NOTICES.md
├── src/            # Windows app source
├── ocr/            # Offline OCR library & verification scripts
├── scripts/        # Release packaging script (package.ps1)
├── docs/           # Preview screenshots
├── README.md
└── README.zh-CN.md
```
