$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$PilotDir = Split-Path -Parent $ScriptDir
$DistWin = Join-Path $PilotDir "dist\windows\VieNeu-Studio-Windows"
$ZipPath = Join-Path $PilotDir "dist\VieNeu-Studio-Windows-x64.zip"

Write-Host "==> [1/4] Building Rust Windows release binary (.exe)..."
Push-Location $PilotDir
cargo build --release
Pop-Location

Write-Host "==> [2/4] Preparing portable folder..."
if (Test-Path $DistWin) { Remove-Item -Recurse -Force $DistWin }
New-Item -ItemType Directory -Force -Path (Join-Path $DistWin "tts_worker") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $DistWin "outputs") | Out-Null

Copy-Item (Join-Path $PilotDir "target\release\vieneu-pilot-mac.exe") (Join-Path $DistWin "VieNeu Studio.exe")
Copy-Item (Join-Path $PilotDir "tts_worker\server.py") (Join-Path $DistWin "tts_worker\server.py")

Write-Host "==> [3/4] Writing 1-click Windows runtime installer..."
@"
@echo off
title Cai dat VieNeu-TTS Local Runtime (Windows)
echo === Dang cai dat moi truong VieNeu-TTS (Python 3.12) ===
py -3.12 -m venv "%~dp0.venv"
if errorlevel 1 (
    python -m venv "%~dp0.venv"
)
"%~dp0.venv\Scripts\python.exe" -m pip install --upgrade pip
"%~dp0.venv\Scripts\python.exe" -m pip install vieneu
echo.
echo === Hoan tat! Ban hay mo "VieNeu Studio.exe" de su dung ===
pause
"@ | Set-Content -Encoding ASCII (Join-Path $DistWin "Install-Runtime-Windows.bat")

Write-Host "==> [4/4] Zipping Windows portable package..."
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Compress-Archive -Path $DistWin -DestinationPath $ZipPath -Force
Write-Host "Done: $ZipPath"
