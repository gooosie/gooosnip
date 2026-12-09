param(
    [string]$OutputDirectory = '',
    [string]$BinaryPath = '',
    [string]$ReportPath = ''
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem

$ocrRoot = Split-Path -Parent $PSScriptRoot
$repoRoot = Split-Path -Parent $ocrRoot
if (-not $OutputDirectory) { $OutputDirectory = Join-Path $repoRoot 'dist' }
if (-not $BinaryPath) { $BinaryPath = Join-Path $repoRoot 'target\release\ocr-verify.exe' }
if (-not $ReportPath) { $ReportPath = Join-Path $repoRoot 'target\ocr-report.json' }
$assetsPath = Join-Path $repoRoot 'target\ocr-assets'

$binaryPath = [IO.Path]::GetFullPath($BinaryPath)
$reportPath = [IO.Path]::GetFullPath($ReportPath)
if (-not (Test-Path -LiteralPath $binaryPath)) {
    throw "OCR verify binary not found: $binaryPath. Run '.\ocr\scripts\verify.ps1' or 'cargo build --locked --release -p gooosnip-ocr' first."
}

$cargoToml = Get-Content -LiteralPath (Join-Path $ocrRoot 'Cargo.toml') -Raw -Encoding UTF8
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw 'Failed to read package version from ocr/Cargo.toml.'
}
$version = $Matches[1]

$manifestPath = Join-Path $ocrRoot 'assets.lock.json'
$manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
$assetFiles = @(@{ file = 'rapidocrlite.dll'; sha256 = $manifest.engine.dll_sha256 }) + @($manifest.models)

foreach ($asset in $assetFiles) {
    $path = Join-Path $assetsPath $asset.file
    if (-not (Test-Path -LiteralPath $path)) {
        throw "Missing OCR asset: $path. Run '.\ocr\scripts\setup.ps1' first."
    }
    $actualHash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne $asset.sha256) {
        throw "Asset SHA256 mismatch: $path"
    }
}

$instructions = @'
gooosnip OCR 独立验证工具 — Windows 10/11 x64

使用 PP-OCRv6 Small + RapidOCRLite v5.0.0a17 + Rust FFI。
这是独立的控制台验证工具；主程序已提供选区内 OCR。
完整解压后，在此文件夹打开 PowerShell 执行：

  .\ocr-verify.exe --self-test --repeat 32 --reload 3 --output .\report.json

识别自己的截图文件：

  .\ocr-verify.exe --image "D:\图片\截图.png" --repeat 3 --reload 0 --output .\result.json

结果为 UTF-8 JSON，包含文字、置信度、四角坐标、耗时和资源采样。
默认加载 EXE 旁 assets 文件夹中的引擎与模型。保留整个目录，运行时无需联网。
不需要 Python、.NET、ONNX Runtime、OpenCV 或安装系统 OCR 语言包。
自检生成中英文、深色底、小字号、空白和大图测试图片，位于报告旁的 ocr-fixtures 文件夹。

模型路径按系统代码页传给上游引擎；若目录含当前代码页不支持的字符，可解压到 ASCII 路径。
上游源码：https://github.com/RapidAI/RapidOCRLite/tree/v5.0.0a17
'@

$packageName = "gooosnip-ocr-verify-v$version-windows-x64"
$outDir = [IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Path $outDir -Force | Out-Null

$stageRoot = Join-Path ([IO.Path]::GetTempPath()) ("gooosnip-ocr-pkg-" + [guid]::NewGuid().ToString('N'))
$stageDir = Join-Path $stageRoot $packageName
$stageAssets = Join-Path $stageDir 'assets'
$zipName = "$packageName.zip"
$zipPath = Join-Path $outDir $zipName
$tempZip = Join-Path $stageRoot $zipName

try {
    New-Item -ItemType Directory -Path $stageAssets -Force | Out-Null

    Copy-Item -LiteralPath $binaryPath -Destination (Join-Path $stageDir 'ocr-verify.exe')
    Copy-Item -LiteralPath (Join-Path $repoRoot 'LICENSE') -Destination (Join-Path $stageDir 'LICENSE')
    Copy-Item -LiteralPath (Join-Path $repoRoot 'THIRD_PARTY_NOTICES.md') -Destination (Join-Path $stageDir 'THIRD_PARTY_NOTICES.md')

    foreach ($asset in $assetFiles) {
        Copy-Item -LiteralPath (Join-Path $assetsPath $asset.file) -Destination (Join-Path $stageAssets $asset.file)
    }
    Copy-Item -LiteralPath $manifestPath -Destination (Join-Path $stageAssets 'assets.lock.json')

    if (Test-Path -LiteralPath $reportPath) {
        Copy-Item -LiteralPath $reportPath -Destination (Join-Path $stageDir '验证结果.json')
    }

    [IO.File]::WriteAllText((Join-Path $stageDir '使用说明.txt'), ($instructions -replace "`r?`n", "`r`n") + "`r`n", [Text.UTF8Encoding]::new($true))

    [IO.Compression.ZipFile]::CreateFromDirectory($stageDir, $tempZip, [IO.Compression.CompressionLevel]::Optimal, $true)
    Move-Item -LiteralPath $tempZip -Destination $zipPath -Force

    $zipHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$zipPath.sha256", "$zipHash  $zipName`n", [Text.UTF8Encoding]::new($false))

    Write-Output "Packaged: $zipPath"
    Write-Output "SHA256:   $zipHash"
} finally {
    if (Test-Path -LiteralPath $stageRoot) {
        Remove-Item -LiteralPath $stageRoot -Recurse -Force
    }
}
