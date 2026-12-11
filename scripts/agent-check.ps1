#Requires -Version 5.1
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

# Run all build gates from the repository root so the script works no matter
# where the caller's current directory is. Exits non-zero on the first failure.
$repo = Split-Path -Parent $PSScriptRoot
Push-Location $repo
$exitCode = 0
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

    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw "cargo was not found on PATH"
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
} catch {
    Write-Host ""
    Write-Host "agent-check: FAILED - $($_.Exception.Message)" -ForegroundColor Red
    $exitCode = 1
} finally {
    Pop-Location
}

exit $exitCode
