param(
    [string]$OutputDirectory = '',
    [string]$BinaryPath = '',
    [string]$AssetsDirectory = ''
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem

$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not $OutputDirectory) { $OutputDirectory = Join-Path $repoRoot 'dist' }
if (-not $BinaryPath) { $BinaryPath = Join-Path $repoRoot 'target\release\gooosnip.exe' }
if (-not $AssetsDirectory) { $AssetsDirectory = Join-Path $repoRoot 'target\ocr-assets' }

$exePath = [IO.Path]::GetFullPath($BinaryPath)
if (-not (Test-Path -LiteralPath $exePath)) {
    throw "Release binary not found: $exePath. Run 'cargo build --locked --release' first."
}

$cargoToml = Get-Content -LiteralPath (Join-Path $repoRoot 'Cargo.toml') -Raw -Encoding UTF8
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw 'Failed to read package version from Cargo.toml.'
}
$version = $Matches[1]

$sourceAssets = [IO.Path]::GetFullPath($AssetsDirectory)
$manifestPath = Join-Path $repoRoot 'ocr\assets.lock.json'
$manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
$assetFiles = @(@{ file = 'rapidocrlite.dll'; sha256 = $manifest.engine.dll_sha256 }) + @($manifest.models)

foreach ($asset in $assetFiles) {
    $path = Join-Path $sourceAssets $asset.file
    if (-not (Test-Path -LiteralPath $path)) {
        throw "Missing OCR asset: $path. Run '.\ocr\scripts\setup.ps1' first."
    }
    $actualHash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne $asset.sha256) {
        throw "OCR asset SHA256 mismatch: $path"
    }
}

$pluginId = 'ocr-rapidocr-v6-small'
$pluginManifest = @"
{
  "schema_version": 1,
  "id": "$pluginId",
  "name": "RapidOCR PP-OCRv6 Small",
  "version": "$($manifest.engine.version)",
  "kind": "ocr",
  "engine": "rapidocr",
  "library": "rapidocrlite.dll",
  "det_model": "PP-OCRv6_det_small.onnx",
  "rec_model": "PP-OCRv6_rec_small.onnx",
  "dict": "ppocrv6_dict.txt",
  "priority": 100
}
"@

$packageName = "gooosnip-v$version-windows-x64"
$outDir = [IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Path $outDir -Force | Out-Null

$stageRoot = Join-Path ([IO.Path]::GetTempPath()) ("gooosnip-pkg-" + [guid]::NewGuid().ToString('N'))
$stageDir = Join-Path $stageRoot $packageName
$pluginDir = Join-Path $stageDir "plugins\$pluginId"
$zipName = "$packageName.zip"
$zipPath = Join-Path $outDir $zipName
$tempZip = Join-Path $stageRoot $zipName

try {
    New-Item -ItemType Directory -Path $pluginDir -Force | Out-Null

    Copy-Item -LiteralPath $exePath -Destination (Join-Path $stageDir 'gooosnip.exe')
    Copy-Item -LiteralPath (Join-Path $repoRoot 'LICENSE') -Destination (Join-Path $stageDir 'LICENSE')
    Copy-Item -LiteralPath (Join-Path $repoRoot 'THIRD_PARTY_NOTICES.md') -Destination (Join-Path $stageDir 'THIRD_PARTY_NOTICES.md')

    foreach ($asset in $assetFiles) {
        Copy-Item -LiteralPath (Join-Path $sourceAssets $asset.file) -Destination (Join-Path $pluginDir $asset.file)
    }
    Copy-Item -LiteralPath $manifestPath -Destination (Join-Path $pluginDir 'assets.lock.json')

    [IO.File]::WriteAllText((Join-Path $pluginDir 'plugin.json'), ($pluginManifest -replace "`r?`n", "`n") + "`n", [Text.UTF8Encoding]::new($false))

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
