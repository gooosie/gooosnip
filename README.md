<div align="center">

# gooosnip

**A fast, lightweight Windows screenshot tool with annotations, privacy redaction, inline offline OCR, and always-on-top pinning.**

English | [简体中文](README.zh-CN.md)

</div>

![gooosnip Preview](docs/preview-en.png)

## Features

- **Instant Capture & Window Snapping** — Press `Alt+F1` (or click the tray icon) to freeze the screen. Click to snap to any window, or drag freely to select a custom area. Supports multi-monitor setups and high-DPI displays.
- **Precision Color Picking** — The crosshair switches between black and white with the background. A pixel magnifier with HEX and RGB values appears while positioning or resizing a capture; press `C` to copy `#RRGGBB` and exit.
- **Clean Annotations** — Draw rectangles, arrows, freehand strokes, and crisp text directly on your capture. Every mark can be selected, moved, resized, re-edited, or undone (`Ctrl+Z`).
- **Privacy Redaction** — Press `M` and drag to cover sensitive content with opaque, background-matched particles. Hidden areas stay completely covered when copying, saving, pinning, or running OCR.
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
| Copy color (`#RRGGBB`) & exit | `C` (while magnifier is shown) |
| Rectangle / Arrow / Pen / Text / Select | `R` / `A` / `P` / `T` / `V` |
| Redact | Press `M` and drag; move or resize the mask afterward |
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
| Copy selected (or all) text & exit | Click **Copy Text / Copy All** / `Ctrl+C` / `Enter` |
| Return to screenshot selection | `Esc` / `O` / Click outside selection |

---

## Choose a Portable Edition

Both editions use the same `gooosnip.exe` and support capture, annotations, redaction, and pinning.

| Edition | Archive | Text recognition |
| --- | --- | --- |
| **Full (recommended)** | `gooosnip-v<version>-windows-x64.zip` | Includes the offline RapidOCR plugin |
| **Lite** | `gooosnip-v<version>-windows-x64-lite.zip` | Uses Windows OCR when the required language pack is available |

To add RapidOCR to Lite, copy the `plugins/` folder from Full next to `gooosnip.exe` and restart the app.

---

## Build from Source

Requires Windows 10/11 (x64), [Rust](https://www.rust-lang.org/), and Visual Studio Build Tools (Desktop development with C++).

```powershell
# Download and verify offline OCR plugin assets (first time only)
.\ocr\scripts\setup.ps1

# Run tests and build release binary
cargo test --workspace --locked
cargo build --locked --release

# Create Full and Lite ZIPs and a .sha256 checksum for each in dist/
.\scripts\package.ps1
```

For full native OCR verification (including C/Rust ABI layout and Unicode path tests), run `.\ocr\scripts\verify.ps1`.

## License

gooosnip is licensed under the [MIT License](LICENSE). Third-party software,
OCR models and dictionaries retain their own licenses; see
[third-party notices](THIRD_PARTY_NOTICES.md).
