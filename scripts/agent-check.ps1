Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent $PSScriptRoot
Push-Location $repo
try {
    function Invoke-Checked {
        param(
            [Parameter(Mandatory = $true)][string]$Label,
            [Parameter(Mandatory = $true)][scriptblock]$Action
        )

        Write-Host "== $Label ==" -ForegroundColor Cyan
        & $Action
        if ($LASTEXITCODE -ne 0) {
            throw "$Label failed with exit code $LASTEXITCODE"
        }
    }

    Invoke-Checked "cargo fmt" { cargo fmt --all -- --check }
    Invoke-Checked "cargo clippy" { cargo clippy --all-targets }
    Invoke-Checked "cargo test --release" { cargo test --release }
    Invoke-Checked "cargo build --release" { cargo build --release }

    if (Test-Path ".env") {
        Write-Host "== --config ==" -ForegroundColor Cyan
        & ".\target\release\jarvis-rs.exe" --config
        if ($LASTEXITCODE -ne 0) {
            throw "--config failed with exit code $LASTEXITCODE"
        }
    } else {
        Write-Warning ".env not found; skipping --config"
    }

    Write-Host "agent-check: OK" -ForegroundColor Green
} finally {
    Pop-Location
}
