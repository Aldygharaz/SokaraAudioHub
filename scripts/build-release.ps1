$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root

Write-Host "=== Stop running instance ===" -ForegroundColor Cyan
Get-Process SokaraAudioHub, sokara-app -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500

Write-Host "=== Build release exe (Native Jalur 2) ===" -ForegroundColor Cyan
cargo test -p sokara-audio --test zero_alloc_worker -- --test-threads=1
if ($LASTEXITCODE -ne 0) { exit 1 }
cargo build --release -p sokara-app; if ($LASTEXITCODE -ne 0) { exit 1 }

$exe = "target/release/SokaraAudioHub.exe"
if (-not (Test-Path $exe)) {
    if (Test-Path "target/release/sokara-app.exe") {
        $exe = "target/release/sokara-app.exe"
    } else {
        Write-Error "Release exe not found at $exe"; exit 1
    }
}
$exeTime = (Get-Item $exe).LastWriteTime
$newest = Get-ChildItem crates -Recurse -File -Include *.rs,*.toml |
  Where-Object { $_.FullName -notmatch 'node_modules|\\target\\' } |
  Sort-Object LastWriteTime -Descending | Select-Object -First 1
if ($exeTime -lt $newest.LastWriteTime) { Write-Error "EXE is older than $($newest.FullName). Build did not update the exe."; exit 1 }

New-Item -ItemType Directory -Force release | Out-Null
Copy-Item $exe release/SokaraAudioHub.exe -Force
$info = (Get-Item release/SokaraAudioHub.exe).VersionInfo
$hash = (Get-FileHash release/SokaraAudioHub.exe -Algorithm SHA256).Hash
Write-Host ("BUILD OK  {0}  v{1}  {2:N0} bytes  {3}  SHA256 {4}" -f $info.FileDescription, $info.ProductVersion,
  (Get-Item release/SokaraAudioHub.exe).Length, $exeTime, $hash) -ForegroundColor Green
