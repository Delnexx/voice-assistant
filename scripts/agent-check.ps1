Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent $PSScriptRoot
Push-Location $repo
try {
    Write-Host "== cargo fmt ==" -ForegroundColor Cyan
    cargo fmt --all -- --check

    Write-Host "== cargo test --release ==" -ForegroundColor Cyan
    cargo test --release

    Write-Host "== cargo build --release ==" -ForegroundColor Cyan
    cargo build --release

    if (Test-Path ".env") {
        Write-Host "== --config ==" -ForegroundColor Cyan
        & ".\target\release\jarvis-rs.exe" --config
    } else {
        Write-Warning ".env not found; skipping --config"
    }

    Write-Host "agent-check: OK" -ForegroundColor Green
} finally {
    Pop-Location
}
