# scripts/package-release.ps1
# Packages a portable Windows x64 ZIP + SHA256SUMS.txt for GitHub Releases or sharing.
param(
    [string]$Tag = "v0.16.0",
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root

if ([string]::IsNullOrWhiteSpace($Tag)) {
    $Tag = "v0.16.0"
}

Write-Host "=== [1/4] Stop running Sokara processes ===" -ForegroundColor Cyan
Get-Process SokaraAudioHub, sokara-app -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 300

if (-not $SkipTests) {
    Write-Host "=== [2/4] Run workspace checks (skipping local private WAV fixtures) ===" -ForegroundColor Cyan
    $env:SOKARA_SKIP_VOICE_FILES = "1"
    cargo fmt --all -- --check
    if ($LASTEXITCODE -ne 0) { exit 1 }
    cargo clippy --workspace --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { exit 1 }
    cargo test --workspace -- --test-threads=1
    if ($LASTEXITCODE -ne 0) { exit 1 }
} else {
    Write-Host "=== [2/4] Skipping tests (-SkipTests) ===" -ForegroundColor Yellow
}

Write-Host "=== [3/4] Build release executable ===" -ForegroundColor Cyan
cargo build --release -p sokara-app
if ($LASTEXITCODE -ne 0) { exit 1 }

$targetExe = "target/release/SokaraAudioHub.exe"
if (-not (Test-Path $targetExe)) {
    Write-Error "Release executable not found at $targetExe"
    exit 1
}

New-Item -ItemType Directory -Force "release" | Out-Null
$releaseExe = "release/SokaraAudioHub.exe"
Copy-Item $targetExe $releaseExe -Force

Write-Host "=== [4/4] Assemble portable ZIP & SHA256 checksums ===" -ForegroundColor Cyan
$stageName = "SokaraAudioHub-$Tag-win64"
$stageDir = Join-Path "release/dist" $stageName
New-Item -ItemType Directory -Force $stageDir | Out-Null

Copy-Item $releaseExe (Join-Path $stageDir "SokaraAudioHub.exe") -Force
Copy-Item "docs/QUICKSTART.txt" (Join-Path $stageDir "QUICKSTART.txt") -Force
Copy-Item "LICENSE" (Join-Path $stageDir "LICENSE") -Force
Copy-Item "THIRD_PARTY_NOTICES.md" (Join-Path $stageDir "THIRD_PARTY_NOTICES.md") -Force

$exeHash = (Get-FileHash (Join-Path $stageDir "SokaraAudioHub.exe") -Algorithm SHA256).Hash
"$exeHash  SokaraAudioHub.exe" | Set-Content -Path (Join-Path $stageDir "SHA256SUMS.txt") -Encoding ASCII

$zipName = "SokaraAudioHub-$Tag-win64-portable.zip"
$zipPath = Join-Path "release" $zipName
Compress-Archive -Path "$stageDir\*" -DestinationPath $zipPath -CompressionLevel Optimal -Force

$zipHash = (Get-FileHash $zipPath -Algorithm SHA256).Hash
@(
    "$zipHash  $zipName"
    "$exeHash  SokaraAudioHub.exe"
) | Set-Content -Path "release/SHA256SUMS.txt" -Encoding ASCII

$zipBytes = (Get-Item $zipPath).Length
$exeBytes = (Get-Item $releaseExe).Length
Write-Host ("PACKAGE OK  {0} ({1:N0} bytes)  SHA256 {2}" -f $zipName, $zipBytes, $zipHash) -ForegroundColor Green
Write-Host ("EXE     OK  SokaraAudioHub.exe ({0:N0} bytes)  SHA256 {1}" -f $exeBytes, $exeHash) -ForegroundColor Green
