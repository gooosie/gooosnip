param([int]$Repeat = 256, [int]$Reload = 8)
$ErrorActionPreference = 'Stop'
$ocrRoot = Split-Path -Parent $PSScriptRoot
$repoRoot = Split-Path -Parent $ocrRoot
$assetsPath = Join-Path $repoRoot 'target\ocr-assets'
$abiPath = Join-Path $repoRoot 'target\ocr-abi'
$verifyTmp = Join-Path $repoRoot 'target\ocr-verify-tmp'

Push-Location $repoRoot
try {
    & (Join-Path $PSScriptRoot 'setup.ps1')

    foreach ($arguments in @(
        @('fmt', '--all', '--', '--check'),
        @('check', '--locked', '-p', 'gooosnip-ocr'),
        @('test', '--locked', '-p', 'gooosnip-ocr'),
        @('clippy', '--locked', '-p', 'gooosnip-ocr', '--all-targets', '--', '-D', 'warnings'),
        @('build', '--locked', '--release', '-p', 'gooosnip-ocr')
    )) {
        & cargo @arguments
        if ($LASTEXITCODE -ne 0) { throw "cargo $arguments failed" }
    }

    $vswherePath = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vsPath = & $vswherePath -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    $msvcPath = Get-ChildItem -LiteralPath (Join-Path $vsPath 'VC\Tools\MSVC') -Directory | Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1 -ExpandProperty FullName
    $kitsPath = (Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10
    $sdkVersion = Get-ChildItem -LiteralPath (Join-Path $kitsPath 'Include') -Directory | Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } | Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1 -ExpandProperty Name

    $savedInclude = $env:INCLUDE
    $savedLib = $env:LIB
    New-Item -ItemType Directory -Path $abiPath -Force | Out-Null
    try {
        $env:INCLUDE = "$msvcPath\include;$kitsPath\Include\$sdkVersion\ucrt;$kitsPath\Include\$sdkVersion\shared;$kitsPath\Include\$sdkVersion\um"
        $env:LIB = "$msvcPath\lib\x64;$kitsPath\Lib\$sdkVersion\ucrt\x64;$kitsPath\Lib\$sdkVersion\um\x64"
        $headerDirectory = Join-Path $assetsPath 'sdk\RapidOCRLite-SDK-win_amd64-5.0.0a17\include'
        & (Join-Path $msvcPath 'bin\Hostx64\x64\cl.exe') /nologo /EHsc /MT "/I$headerDirectory" (Join-Path $PSScriptRoot 'abi-check.cpp') "/Fo$abiPath\abi-check.obj" "/Fe$abiPath\abi-check.exe"
        if ($LASTEXITCODE -ne 0) { throw 'C ABI layout probe did not compile' }
    } finally {
        $env:INCLUDE = $savedInclude
        $env:LIB = $savedLib
    }

    $binaryPath = Join-Path $repoRoot 'target\release\ocr-verify.exe'
    $nativeLayout = (& (Join-Path $abiPath 'abi-check.exe')) -join [Environment]::NewLine
    $rustLayout = (& $binaryPath --abi) -join [Environment]::NewLine
    if ($nativeLayout -ne $rustLayout) { throw "C/Rust ABI mismatch! C:$nativeLayout Rust:$rustLayout" }
    Write-Output 'C/Rust ABI layouts match.'

    & cargo test --locked -p gooosnip-ocr -- --ignored --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw 'Native model error-path test failed' }

    $reportPath = Join-Path $repoRoot 'target\ocr-report.json'
    & $binaryPath --self-test --repeat $Repeat --reload $Reload --output $reportPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Native OCR self-test failed' }
    $report = Get-Content -LiteralPath $reportPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $report.repeat | ConvertTo-Json -Depth 4

    $unicodeAssets = Join-Path $verifyTmp '中文路径验证'
    New-Item -ItemType Directory -Path $unicodeAssets -Force | Out-Null
    try {
        foreach ($name in @('rapidocrlite.dll', 'PP-OCRv6_det_small.onnx', 'PP-OCRv6_rec_small.onnx', 'ppocrv6_dict.txt')) {
            Copy-Item -LiteralPath (Join-Path $assetsPath $name) -Destination (Join-Path $unicodeAssets $name) -Force
        }
        & $binaryPath --assets $unicodeAssets --self-test --repeat 1 --reload 0 --output (Join-Path $verifyTmp 'unicode-report.json') | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'Chinese model path test failed' }

        $unicodeImagePath = Join-Path $verifyTmp '中文图片.png'
        Copy-Item -LiteralPath (Join-Path $repoRoot 'docs\preview-zh.png') -Destination $unicodeImagePath -Force
        & $binaryPath --image $unicodeImagePath --repeat 3 --reload 0 --output (Join-Path $verifyTmp 'image-report.json') | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'WIC file decoding test failed' }
    } finally {
        if (Test-Path -LiteralPath $verifyTmp) {
            Remove-Item -LiteralPath $verifyTmp -Recurse -Force
        }
    }
} finally {
    Pop-Location
}
