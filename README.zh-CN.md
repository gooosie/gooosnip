<div align="center">

# gooosnip

**轻量、极速的 Windows 截图工具，内置标注、选区内离线 OCR 与置顶贴图。**

[English](README.md) | 简体中文

</div>

![gooosnip 效果预览](docs/preview-zh.png)

## 主要特性

- **极速截图与窗口吸附** — 按 `Alt+F1`（或左键单击托盘图标）即可冻结屏幕；单击自动吸附窗口，按住拖动自由框选，支持多显示器与高分屏。
- **清爽高效的标注** — 支持矩形、箭头、画笔与文字标注；所有标记均可再次选中移动、缩放、双击重编辑及撤销（`Ctrl+Z`）。
- **选区内离线 OCR** — 按 `O`（或点击提取文字图标）直接在截图选框内识别并拖选文字，无需弹出额外窗口；复制后立即退出蒙层，直接 `Ctrl+V` 粘贴，全程离线运行。
- **无边框置顶贴图** — 将截图固定在屏幕最前端作为参考，带柔和阴影，支持跨屏拖动，双击或按 `Esc` 即可关闭。
- **自动浅色 / 深色主题** — 自动跟随 Windows 系统外观，提供 **Tokyo Night Day**（浅色）与 **Tokyo Night**（深色）双主题。
- **自动跟随系统语言** — 支持简体中文、繁体中文、英语、日语、韩语，其余语言默认显示英语。
- **极简便携** — 绿色便携，无需安装额外运行库；静默驻留系统托盘，支持自定义全局快捷键与开机自启。

---

## 快速上手与快捷键

双击运行 `gooosnip.exe` 后程序常驻系统托盘。右键点击托盘图标可进行 **设置快捷键…**、**开机启动** 或 **退出**。

### 截图与标注

| 操作 | 快捷键 / 手势 |
| --- | --- |
| 开始截图 | `Alt+F1`（默认）或左键单击托盘图标 |
| 吸附窗口 / 自由框选 | 单击窗口 / 按住左键拖动 |
| 矩形 / 箭头 / 画笔 / 文字 / 选择 | `R` / `A` / `P` / `T` / `V` |
| 撤销 / 删除选中标记 | `Ctrl+Z` / `Delete` |
| 微调选中标记位置 | 方向键（按住 `Shift` 每次 10 px） |
| 复制截图并退出 | `Enter` / `Ctrl+C` / 双击选区内部 |
| 保存为 PNG | `Ctrl+S` |
| 提取文字（OCR） | `O` |
| 逐级取消 / 退出截图 | `Esc`（或右键退出） |

### 选区内 OCR 模式

| 操作 | 快捷键 / 手势 |
| --- | --- |
| 拖选文字 / 选整行 / 全选 | 左键拖动 / 双击文字行 / `Ctrl+A` |
| 复制选中（或全部）文字并退出 | 点击 **复制选中 / 复制全文** / `Ctrl+C` / `Enter` |
| 返回截图选区（保留标注） | `Esc` / `O` / 点击选区外部 |

---

## 便携版 OCR 插件说明

便携压缩包内置离线高精度 OCR 插件，位于 `plugins/ocr-rapidocr-v6-small/` 目录：

- **可自由精简**：删除该插件文件夹后，程序会自动回退到 Windows 系统自带 OCR（如系统已安装对应语言包）。
- **开箱即用**：无需安装 Python、.NET 或其他第三方运行环境。

---

## 从源码构建

需要 Windows 10/11 (x64)、[Rust](https://www.rust-lang.org/) 以及 Visual Studio Build Tools（“使用 C++ 的桌面开发”工作负载）。

```powershell
# 首次下载并校验离线 OCR 插件资源
.\ocr\scripts\setup.ps1

# 运行测试并构建发布版本
cargo test --workspace --locked
cargo build --locked --release

# 生成便携 ZIP 与 SHA256 校验文件到 dist/
.\scripts\package.ps1
```

完整原生 OCR 验证（含 C/Rust ABI 布局和中文路径测试）请运行 `.\ocr\scripts\verify.ps1`。

## 许可证

gooosnip 自身采用 [MIT 许可证](LICENSE)。第三方软件、OCR 模型和字典保留各自的许可证，
详见[第三方声明](THIRD_PARTY_NOTICES.md)。

## 目录结构

```text
.
├── Cargo.toml
├── LICENSE
├── THIRD_PARTY_NOTICES.md
├── src/            # Windows 主程序源码
├── ocr/            # 离线 OCR 封装与验证脚本
├── scripts/        # 发布打包脚本（package.ps1）
├── docs/           # 效果预览图
├── README.md
└── README.zh-CN.md
```
