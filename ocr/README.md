# gooosnip OCR FFI 验证

Windows x64 验证工具与可复用 Rust 库。采用 PP-OCRv6 Small 检测／识别模型和 RapidOCRLite `v5.0.0a17` 的 C ABI；主截图程序已使用该库在原截图选框内提供文字定位、拖选和复制。

本项目 Rust 源码采用 [MIT 许可证](../LICENSE)；原生引擎、模型与字典的授权和来源见
[第三方声明](../THIRD_PARTY_NOTICES.md)。发布包统一随附这两份文件。

Rust 仅依赖微软 `windows` crate 0.58。原生推理使用校验固定的上游 DLL，模型在本地加载；无需 Python、.NET、ONNX Runtime、OpenCV 或系统 OCR 语言包。验证所用 DLL 的 PE 导入依赖检查仅列出 `KERNEL32.dll`，没有额外 VC++ 运行时 DLL。

## 运行

在仓库根目录执行，以读取 `.cargo/config.toml` 的静态 CRT 构建配置：

```powershell
# 首次下载固定版本 SDK、模型与字典，并验证 SHA256。
.\ocr\scripts\setup.ps1

# 单元测试、C/Rust ABI 检查、真实 FFI、自检图、资源采样及路径测试。
# ABI 检查需要已经用于本项目构建的 Visual Studio C++ 工具链和 Windows SDK。
.\ocr\scripts\verify.ps1

# 独立运行自检；结果为 UTF-8 JSON，测试图片写到报告旁的 ocr-fixtures/。
.\target\release\ocr-verify.exe --self-test --repeat 256 --reload 8 --output target\ocr-report.json

# 使用实际截图文件。仅处理指定的本地文件，不会自动抓取桌面。
.\target\release\ocr-verify.exe --image "D:\图片\截图.png" --repeat 16 --reload 2 --output target\ocr-custom-report.json

# 生成带 DLL、模型、字典及测试结果的便携验证包。
.\ocr\scripts\package.ps1
```

`--image` 支持系统 WIC 可以解码的 PNG/JPEG/BMP 等格式，透明像素合成到白底；输入会转成与 `CroppedImage` 一致的 Top-Down、不透明 BGRA8。随后在内存中转成 RGB 调用 C ABI，无中间图片编码。运行时不联网、不写剪贴板，也不注册热键。

参数范围：`--repeat 1..1000`，`--reload 0..16`。`--abi` 只输出 Rust 结构布局，不加载引擎。未指定 `--image` 时运行合成测试。便携包默认从 EXE 旁的 `assets/` 加载；开发构建默认从 `target/ocr-assets/` 加载，也可以用 `--assets DIR` 指定。

## 后端边界

`src/lib.rs` 定义与引擎无关的 `OcrBackend`、`BgraImage`、`OcrResult`、`TextLine`、`TextSpan`、`OcrError`。调用方传入宽、高、借用的 BGRA 切片；结果拥有 UTF-8 文字、可选置信度和按左上／右上／右下／左下排列的四角坐标。每行 `spans` 提供字符级坐标及原文 UTF-8 范围，便于选择部分文字而不丢失英文空格。坐标始终相对于输入选区，单位为物理像素。置信度是引擎分数，不代表经过校准的正确概率。

```rust
let view = BgraImage {
    width: cropped.width as u32,
    height: cropped.height as u32,
    pixels: &cropped.pixels,
};
let backend: &mut dyn OcrBackend = &mut engine;
let result = backend.recognize(view)?;
```

替换后端时实现同一 trait，截图、选框内文字交互和文本剪贴板不需要接触 C 指针。库是独立 Cargo 包，主程序已将未叠加标记的原始裁剪图交给工作线程；字符几何和原文范围均为 Rust 自有数据。

`RapidOcr` 明确不实现 `Send`／`Sync`。在专属线程创建、复用、销毁引擎，通过通道传递拥有所有权的图像和结果；不要每次识别都重建模型。验证程序已经采用这一线程归属方式。

## 原生实现

- 引擎版本：`v5.0.0a17`，提交 `fc1173364cac4ad1423f21200cfc75ecb3ddfe12`，仍为上游预发布版本。
- 模型：`PP-OCRv6_det_small.onnx`、`PP-OCRv6_rec_small.onnx`、匹配的 `ppocrv6_dict.txt`。URL 与 SHA256 记录在 `assets.lock.json`。
- CPU 后端，检测长边上限 1280，关闭方向分类，`rec_fast_mode=0`。不使用实验性的 Indra lite 模型；实际 CPU 指令集和线程数写入报告。上游 `PPOCR_*` 环境变量仍可能影响原生配置，默认验证应在未设置这些覆盖项的环境中运行。
- DLL 从显式绝对路径加载，依赖搜索限于该目录和系统目录。`rpocr_options_init_ex` 携带实际结构大小；不依赖 C 头文件中的初始化宏。
- 结果、引擎和 DLL 均由 RAII 管理；先把文字与坐标复制为 Rust 数据，再用原生 `rpocr_result_free` 释放。错误和空结果路径也会释放，DLL 在引擎销毁后卸载。
- 上游 Windows 模型读取使用窄字符 `std::ifstream`。适配层按 Windows 系统代码页编码模型路径，禁止有损替换；常见中文路径已验证。字符无法用当前代码页表示时会明确报错，此时可将模型放到 ASCII 路径。后续若要求任意 Unicode／长路径，可以扩展原生宽字符或内存加载接口。

## 验证范围

自动验证白底、深色底、18px 小字、空白图和 1800×380 大图中的已知中英文；大图触发检测缩放，并检查输出坐标已还原到原始图像。另用系统 WIC 解码项目已有的标记输出 PNG。

`verify.ps1` 还覆盖：

- BGRA 通道及上下行顺序、不合法像素缓冲在进入 FFI 前被拒绝、另一后端通过相同接口调用。
- MSVC 根据固定 SDK 的真实 C 头文件输出结构大小／关键偏移，与 Rust 的 `repr(C)` 布局对比。
- 原生模型加载错误、复制线程局部错误文本、随后成功加载和识别；空结果安全释放。
- 连续 256 次混合输入的结果稳定性、原图坐标范围、每 16 次的私有内存／内核句柄采样，以及 8 次加载—识别—销毁。
- 结果在引擎销毁后仍可读取、中文模型目录、中文图片路径。
- `rpocr_result_words(single_char=1)` / `rpocr_words_free` 的结构布局、UTF-8 原文映射和字符坐标，包括触发检测缩放的大图。

有限次资源采样用于发现明显增长，不等同于长期泄漏证明；合成图完全匹配也不等于真实截图的整体准确率。当前未验证 Windows ARM64、非 AVX2 机器及全部 Windows 10/11 版本。

2026-12-08 本机 CPU（AVX2，原生 12 线程）验证：模型加载约 248 ms，900×190 的三种含文字样本首次识别约 76–88 ms，1800×380 大图约 100 ms。256 次混合输入的私有内存采样约 57–63 MiB，内核句柄保持 127；8 次引擎重建后仍为 127。完整记录见 [实测 JSON](validation/report-2026-12-08.json) 和 [C/Rust ABI 布局](validation/abi-layout.txt)。`cargo check/test/clippy/build --release` 及独立的原生错误路径测试均通过。

当前采用外置 DLL 与模型的插件目录形态；如需完全单文件分发，还需静态链接原生引擎并处理模型资源释放或内存加载。

上游来源：[RapidOCRLite](https://github.com/RapidAI/RapidOCRLite/tree/v5.0.0a17)、[C API](https://github.com/RapidAI/RapidOCRLite/blob/v5.0.0a17/include/rapidocrlite/rapidocrlite.h)、[模型清单](https://github.com/RapidAI/RapidOCRLite/blob/v5.0.0a17/python/src/rapidocr/default_models.yaml)。组件归属和许可证正文统一收录于根目录的 `THIRD_PARTY_NOTICES.md`。
