param([string]$AssetsDirectory = '')
$ErrorActionPreference = 'Stop'
$ocrRoot = Split-Path -Parent $PSScriptRoot
$snipRoot = Split-Path -Parent $ocrRoot
if (-not $AssetsDirectory) { $AssetsDirectory = Join-Path $snipRoot 'target\ocr-assets' }
$assetsPath = [IO.Path]::GetFullPath($AssetsDirectory)
$downloadsPath = Join-Path $snipRoot 'target\ocr-downloads'
New-Item -ItemType Directory -Path $assetsPath,$downloadsPath -Force | Out-Null
$manifest = Get-Content -LiteralPath (Join-Path $ocrRoot 'assets.lock.json') -Raw -Encoding UTF8 | ConvertFrom-Json

function Assert-Hash([string]$Path, [string]$Expected) {
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $Expected) {
        throw "SHA256 mismatch: $Path"
    }
}
function Get-Artifact([string]$Url, [string]$Path, [string]$Hash) {
    if (-not (Test-Path -LiteralPath $Path)) {
        $partialPath = "$Path.partial"
        Invoke-WebRequest -Uri $Url -OutFile $partialPath
        Assert-Hash $partialPath $Hash
        Move-Item -LiteralPath $partialPath -Destination $Path
    }
    Assert-Hash $Path $Hash
}
$archivePath = Join-Path $downloadsPath $manifest.engine.file
Get-Artifact $manifest.engine.url $archivePath $manifest.engine.sha256
$sdkDirectory = Join-Path $assetsPath 'sdk'
Expand-Archive -LiteralPath $archivePath -DestinationPath $sdkDirectory -Force
$sdkPath = Join-Path $sdkDirectory 'RapidOCRLite-SDK-win_amd64-5.0.0a17'
Assert-Hash (Join-Path $sdkPath 'bin\rapidocrlite.dll') $manifest.engine.dll_sha256
Assert-Hash (Join-Path $sdkPath 'include\rapidocrlite\rapidocrlite.h') $manifest.engine.header_sha256
$runtimePath = Join-Path $assetsPath 'rapidocrlite.dll'
if (-not (Test-Path -LiteralPath $runtimePath) -or (Get-FileHash -LiteralPath $runtimePath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $manifest.engine.dll_sha256) {
    Copy-Item -LiteralPath (Join-Path $sdkPath 'bin\rapidocrlite.dll') -Destination $runtimePath -Force
}
foreach ($model in $manifest.models) {
    Get-Artifact $model.url (Join-Path $assetsPath $model.file) $model.sha256
}
Copy-Item -LiteralPath (Join-Path $ocrRoot 'assets.lock.json') -Destination $assetsPath -Force
Write-Output "Verified CPU SDK and PP-OCRv6 Small assets: $assetsPath"
