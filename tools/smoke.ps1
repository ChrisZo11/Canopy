param(
    [string]$ScreenshotPath = "",
    [string]$DemoArg = ""
)

$ErrorActionPreference = "Stop"

Add-Type @"
using System;
using System.Runtime.InteropServices;

public class Win32Check {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr FindWindow(string lpClassName, string lpWindowName);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool IsWindowVisible(IntPtr hWnd);
}
"@

function Test-TaskbarVisible {
    $h = [Win32Check]::FindWindow("Shell_TrayWnd", $null)
    if ($h -eq [IntPtr]::Zero) { return $false }
    return [Win32Check]::IsWindowVisible($h)
}

function Save-Screenshot([string]$OutPath) {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object System.Drawing.Bitmap($bounds.Width, $bounds.Height)
    $gfx = [System.Drawing.Graphics]::FromImage($bmp)
    $gfx.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
    $dir = Split-Path -Parent $OutPath
    if ($dir -and -not (Test-Path $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    $bmp.Save($OutPath, [System.Drawing.Imaging.ImageFormat]::Png)
    $gfx.Dispose()
    $bmp.Dispose()
}

$exe = Join-Path $PSScriptRoot "..\target\release\canopy.exe"
if (-not (Test-Path $exe)) {
    Write-Host "FAIL: canopy.exe not found at $exe"
    exit 1
}

$allPass = $true
$proc = $null

try {
    if ($DemoArg) {
        $proc = Start-Process -FilePath $exe -ArgumentList "--demo", $DemoArg -PassThru
    } else {
        $proc = Start-Process -FilePath $exe -ArgumentList "--shell" -PassThru
    }
    Start-Sleep -Seconds 4

    $samples = @()
    for ($i = 0; $i -lt 3; $i++) {
        $samples += (-not (Test-TaskbarVisible))
        if ($i -lt 2) { Start-Sleep -Milliseconds 500 }
    }
    $tbHidden = $samples[1] -and $samples[2]
    if ($tbHidden) {
        Write-Host "PASS: Taskbar is hidden while Canopy runs (samples=$($samples -join ','))"
    } else {
        Write-Host "FAIL: Taskbar is still visible while Canopy runs (samples=$($samples -join ','))"
        $allPass = $false
    }

    if ($ScreenshotPath) {
        Save-Screenshot $ScreenshotPath
        Write-Host "PASS: Saved screenshot to $ScreenshotPath"
    }
} finally {
    if ($proc -and -not $proc.HasExited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Seconds 2
}

$tbRestored = Test-TaskbarVisible
if ($tbRestored) {
    Write-Host "PASS: Taskbar restored after forced exit"
} else {
    Write-Host "FAIL: Taskbar NOT visible after exit; running --restore"
    & $exe --restore
    Start-Sleep -Seconds 1
    $allPass = $false
}

$remaining = Get-Process -Name "canopy" -ErrorAction SilentlyContinue
if (-not $remaining) {
    Write-Host "PASS: No canopy processes remain"
} else {
    Write-Host "FAIL: canopy processes still running"
    $remaining | Stop-Process -Force -ErrorAction SilentlyContinue
    $allPass = $false
}

if (-not $allPass) {
    exit 1
}
