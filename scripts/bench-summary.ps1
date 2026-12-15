#Requires -Version 5.1

# Summarise JARVIS [perf] lines from a log file or stdin.
# Usage:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\bench-summary.ps1 -Path .\run.log
#   Get-Content .\run.log | .\scripts\bench-summary.ps1

[CmdletBinding()]
param(
    [Parameter(Position = 0)][string]$Path = "",
    [Parameter(ValueFromPipeline = $true)][string[]]$InputObject
)

begin {
    Set-StrictMode -Version Latest
    $ErrorActionPreference = "Stop"

    function Get-Median {
        param([double[]]$Values)
        if ($Values.Count -eq 0) { return $null }
        $sorted = $Values | Sort-Object
        $mid = [int][Math]::Floor($sorted.Count / 2)
        if ($sorted.Count % 2 -eq 1) {
            return $sorted[$mid]
        }
        return ($sorted[$mid - 1] + $sorted[$mid]) / 2.0
    }

    function Get-Percentile {
        param([double[]]$Values, [double]$P)
        if ($Values.Count -eq 0) { return $null }
        $sorted = $Values | Sort-Object
        $idx = [int][Math]::Ceiling($P * $sorted.Count) - 1
        if ($idx -lt 0) { $idx = 0 }
        if ($idx -ge $sorted.Count) { $idx = $sorted.Count - 1 }
        return $sorted[$idx]
    }

    $allLines = New-Object System.Collections.Generic.List[string]
    if ($Path) {
        if (-not (Test-Path -LiteralPath $Path)) {
            throw "Log file not found: $Path"
        }
        foreach ($line in Get-Content -LiteralPath $Path) {
            $allLines.Add([string]$line)
        }
    }
}

process {
    if ($null -ne $InputObject) {
        foreach ($line in $InputObject) {
            $allLines.Add([string]$line)
        }
    }
}

end {
    if ($allLines.Count -eq 0 -and [Console]::IsInputRedirected) {
        $piped = [Console]::In.ReadToEnd()
        if ($piped) {
            foreach ($line in ($piped -split "`r?`n")) {
                $allLines.Add($line)
            }
        }
    }

    $samples = @{
        total       = @()
        voice_e2e   = @()
        first_audio = @()
        stt         = @()
        aliases     = @()
        ttft        = @()
        first       = @()
    }

    $turns = 0
    $perfLines = 0

    foreach ($line in $allLines) {
        if ($line -notmatch '\[perf\]') { continue }
        $perfLines++
        if ($line -notmatch '\[perf\]\s+(\w+)\s+total=(\d+)ms') { continue }
        $turns++
        $samples.total += [double]$Matches[2]

        $patterns = @{
            voice_e2e   = 'voice_e2e=(\d+)ms'
            first_audio = 'first_audio=(\d+)ms'
            stt         = '\bstt=(\d+)ms'
            aliases     = 'aliases=(\d+)ms'
        }
        foreach ($key in $patterns.Keys) {
            if ($line -match $patterns[$key]) {
                $samples[$key] += [double]$Matches[1]
            }
        }
        foreach ($m in [regex]::Matches($line, 'ttft=(\d+)ms')) {
            $samples.ttft += [double]$m.Groups[1].Value
        }
        foreach ($m in [regex]::Matches($line, 'first=(\d+)ms')) {
            $samples.first += [double]$m.Groups[1].Value
        }
    }

    if ($perfLines -eq 0) {
        Write-Host "No [perf] lines found." -ForegroundColor Yellow
        exit 1
    }

    Write-Host ("[perf] lines: {0}, turns parsed: {1}" -f $perfLines, $turns) -ForegroundColor Cyan
    Write-Host ("{0,-12} {1,6} {2,10} {3,10}" -f "metric", "n", "median_ms", "p95_ms")
    foreach ($key in @("total", "voice_e2e", "first_audio", "stt", "aliases", "ttft", "first")) {
        $values = [double[]]$samples[$key]
        if ($values.Count -eq 0) { continue }
        $median = Get-Median $values
        $p95 = Get-Percentile $values 0.95
        $medianText = if ($median -eq [Math]::Floor($median)) { "{0:N0}" -f $median } else { "{0:N1}" -f $median }
        Write-Host ("{0,-12} {1,6} {2,10} {3,10}" -f $key, $values.Count, $medianText, ("{0:N0}" -f $p95))
    }
}
