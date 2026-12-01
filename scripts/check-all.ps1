# scripts/check-all.ps1
# Gerbang Kualitas Resmi Sokara Audio Hub (Native Jalur 2)
$ErrorActionPreference = "Stop"

Write-Host "=== [1/4] Cargo Formatting Check ===" -ForegroundColor Cyan
cargo fmt --all -- --check
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "=== [2/4] Cargo Clippy Strict Check ===" -ForegroundColor Cyan
cargo clippy --workspace --all-targets --release -- -D warnings
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "=== [3/4] Cargo Test Workspace ===" -ForegroundColor Cyan
cargo test --workspace -- --test-threads=1
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "=== [4/4] Build Release Executable ===" -ForegroundColor Cyan
& "$PSScriptRoot\build-release.ps1"
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "=== ALL QUALITY GATES PASSED! ===" -ForegroundColor Green
