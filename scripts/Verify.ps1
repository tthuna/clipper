[CmdletBinding()]
param([switch]$Record, [switch]$Launch)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    if ($env:OS -ne 'Windows_NT') { throw 'Windows 11 is required.' }
    cargo build --locked
    if ($LASTEXITCODE) { throw 'Debug build failed' }
    cargo test --locked
    if ($LASTEXITCODE) { throw 'Unit tests failed' }
    if ($Record) {
        Write-Host 'Recording the primary display and system output for 13 seconds.'
        $log = cargo test --locked replay_and_trim -- --ignored --nocapture | Tee-Object -Variable output
        $log | Out-Host
        if ($LASTEXITCODE) { throw 'Capture test failed' }
        $line = $output | Where-Object { $_ -like '*CLIPPER_TEST_DIR=*' } | Select-Object -Last 1
        if (!$line) { throw 'Missing capture test directory' }
        $dir = ($line -split 'CLIPPER_TEST_DIR=',2)[1].Trim()
        if ((Get-Command ffmpeg -ErrorAction SilentlyContinue) -and (Get-Command ffprobe -ErrorAction SilentlyContinue)) {
            foreach ($name in 'clip.mp4','second.mp4','clip_trim.mp4') {
                $path = Join-Path $dir $name
                & ffmpeg -v error -xerror -i $path -f null -
                if ($LASTEXITCODE) { throw "Decode failed for $name" }
                $data = & ffprobe -v error -of json -show_entries stream=codec_type,duration,codec_name,width,height,avg_frame_rate,sample_rate $path | ConvertFrom-Json
                if ($LASTEXITCODE) { throw "Probe failed for $name" }
                $v = $data.streams | Where-Object codec_type -eq video
                $a = $data.streams | Where-Object codec_type -eq audio
                if (!$v.duration -or !$a.duration -or $v.codec_name -ne 'h264' -or $a.codec_name -ne 'aac' -or $v.width -ne 1920 -or $v.height -ne 1080 -or $a.sample_rate -ne '48000') { throw "Unexpected tracks in $name" }
                $diff = [math]::Abs([double]$v.duration - [double]$a.duration)
                Write-Host "$name A/V difference $diff seconds"
                if ($diff -gt 0.050) { throw "A/V difference exceeds 50 ms in $name" }
            }
        } else { Write-Warning 'Decode and duration comparison skipped. Install ffmpeg and ffprobe for these optional checks.' }
    }
    cargo build --release --locked
    if ($LASTEXITCODE) { throw 'Release build failed' }
    if ($Launch) { Start-Process (Resolve-Path 'target\release\clipper.exe').Path }
} finally { Pop-Location }
