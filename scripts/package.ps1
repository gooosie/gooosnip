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
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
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
$liteName = "$packageName-lite"
$outDir = [IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Path $outDir -Force | Out-Null

$stageRoot = Join-Path $outDir (".gooosnip-pkg-" + [guid]::NewGuid().ToString('N'))
$liteDir = Join-Path $stageRoot $liteName
$fullDir = Join-Path $stageRoot $packageName
$pluginDir = Join-Path $fullDir "plugins\$pluginId"
$utf8 = [Text.UTF8Encoding]::new($false)
$keepBackups = $false

try {
    # Snapshot the shared files once so both editions ship the same executable.
    New-Item -ItemType Directory -Path $liteDir -Force | Out-Null
    Copy-Item -LiteralPath $exePath -Destination (Join-Path $liteDir 'gooosnip.exe')
    Copy-Item -LiteralPath (Join-Path $repoRoot 'LICENSE') -Destination $liteDir
    Copy-Item -LiteralPath (Join-Path $repoRoot 'THIRD_PARTY_NOTICES.md') -Destination $liteDir

    Copy-Item -LiteralPath $liteDir -Destination $fullDir -Recurse
    New-Item -ItemType Directory -Path $pluginDir -Force | Out-Null
    foreach ($asset in $assetFiles) {
        Copy-Item -LiteralPath (Join-Path $sourceAssets $asset.file) -Destination (Join-Path $pluginDir $asset.file)
    }
    Copy-Item -LiteralPath $manifestPath -Destination (Join-Path $pluginDir 'assets.lock.json')

    [IO.File]::WriteAllText((Join-Path $pluginDir 'plugin.json'), ($pluginManifest -replace "`r?`n", "`n") + "`n", $utf8)

    # Finish both archives and checksums before replacing any release files.
    $hashes = [ordered]@{}
    foreach ($name in $packageName, $liteName) {
        $stageDir = Join-Path $stageRoot $name
        $zipName = "$name.zip"
        $tempZip = Join-Path $stageRoot $zipName
        [IO.Compression.ZipFile]::CreateFromDirectory($stageDir, $tempZip, [IO.Compression.CompressionLevel]::Optimal, $true)
        $zipHash = (Get-FileHash -LiteralPath $tempZip -Algorithm SHA256).Hash.ToLowerInvariant()
        $hashes[$zipName] = $zipHash
        [IO.File]::WriteAllText("$tempZip.sha256", "$zipHash  $zipName`n", $utf8)
    }

    # Stage on the destination volume so every rename can be undone. Reserve
    # all four output paths before publishing either edition.
    $files = foreach ($zipName in $hashes.Keys) {
        foreach ($fileName in $zipName, "$zipName.sha256") {
            [pscustomobject]@{
                Source = Join-Path $stageRoot $fileName
                Target = Join-Path $outDir $fileName
                Backup = Join-Path $stageRoot "$fileName.bak"
                Published = $false
            }
        }
    }
    try {
        foreach ($file in $files) {
            if (Test-Path -LiteralPath $file.Target) {
                [IO.File]::Move($file.Target, $file.Backup)
            }
        }
        foreach ($file in $files) {
            [IO.File]::Move($file.Source, $file.Target)
            $file.Published = $true
        }
    } catch {
        $failure = $_
        foreach ($file in $files) {
            try {
                if ($file.Published) {
                    [IO.File]::Move($file.Target, $file.Source)
                }
                if ([IO.File]::Exists($file.Backup)) {
                    [IO.File]::Move($file.Backup, $file.Target)
                }
            } catch {
                # Keep recoverable files if an external lock also blocks rollback.
                $keepBackups = $true
                Write-Warning "Could not restore $($file.Target). Backups retained in $stageRoot. $_"
            }
        }
        throw $failure
    }
    foreach ($zipName in $hashes.Keys) {
        $zipPath = Join-Path $outDir $zipName
        Write-Output "Packaged: $zipPath"
        Write-Output "SHA256:   $($hashes[$zipName])"
    }
} finally {
    if (-not $keepBackups -and (Test-Path -LiteralPath $stageRoot -PathType Container)) {
        $stage = Get-Item -LiteralPath $stageRoot -Force
        if ($stage.Parent.FullName.TrimEnd('\') -eq $outDir.TrimEnd('\')) {
            Remove-Item -LiteralPath $stage.FullName -Recurse -Force
        }
    }
}
