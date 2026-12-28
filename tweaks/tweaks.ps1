param(
    [Parameter(Position = 0, Mandatory = $true)]
    [ValidateSet("apply", "undo", "status")]
    [string]$Action,

    [switch]$DryRun,
    [switch]$RestorePoint,

    [ValidateSet("leave", "dark", "light")]
    [string]$Theme = "leave",

    [string]$CursorsPath = "",
    [string]$Wallpaper = "",
    [switch]$RestartExplorer
)

$ErrorActionPreference = "Stop"

$AppDataDir = Join-Path $env:APPDATA "Canopy"
$UndoPath = Join-Path $AppDataDir "undo.json"
$BlankIcoPath = Join-Path $env:ProgramData "Canopy\blank.ico"
$ProfileSrcPath = Join-Path $PSScriptRoot "profile.ps1"

function Test-IsAdmin {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    $p = New-Object Security.Principal.WindowsPrincipal($id)
    return $p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Load-UndoManifest {
    if (Test-Path $UndoPath) {
        $raw = Get-Content -Path $UndoPath -Raw -Encoding UTF8
        if ($raw -and $raw.Trim()) {
            $parsed = $raw | ConvertFrom-Json
            if ($parsed -is [System.Array]) {
                return @($parsed)
            }
            if ($parsed) {
                return @($parsed)
            }
        }
    }
    return @()
}

function Save-UndoManifest([array]$Items) {
    if ($DryRun) { return }
    if (-not (Test-Path $AppDataDir)) {
        New-Item -ItemType Directory -Path $AppDataDir -Force | Out-Null
    }
    $json = ConvertTo-Json -InputObject @($Items) -Depth 5
    Set-Content -Path $UndoPath -Value $json -Encoding UTF8
}

function Find-ManifestIndex([array]$Items, [string]$Path, [string]$Name) {
    for ($i = 0; $i -lt $Items.Count; $i++) {
        if ($Items[$i].path -eq $Path -and $Items[$i].name -eq $Name) {
            return $i
        }
    }
    return -1
}

function Invoke-SpiSetCursors {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class CanopySpi {
    [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern bool SystemParametersInfo(uint uiAction, uint uiParam, IntPtr pvParam, uint fWinIni);

    [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern bool SystemParametersInfo(uint uiAction, uint uiParam, string pvParam, uint fWinIni);
}
"@ -ErrorAction SilentlyContinue
    [CanopySpi]::SystemParametersInfo(0x0057, 0, [IntPtr]::Zero, 3) | Out-Null
}

function Invoke-SpiSetWallpaper([string]$FilePath) {
    Invoke-SpiSetCursors
    [CanopySpi]::SystemParametersInfo(0x0014, 0, $FilePath, 3) | Out-Null
}

function Write-BlankIco([string]$OutPath) {
    if ($DryRun) {
        Write-Host "[DryRun] Would create transparent 16x16 icon at $OutPath"
        return
    }
    $dir = Split-Path -Parent $OutPath
    if (-not (Test-Path $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    # 16x16 32bpp RGBA ICO: 6-byte ICONDIR + 16-byte ICONDIRENTRY + 40-byte BITMAPINFOHEADER + 1024 XOR + 64 AND
    $bytes = New-Object byte[] (6 + 16 + 40 + 1024 + 64)
    # ICONDIR
    $bytes[2] = 1; $bytes[4] = 1
    # ICONDIRENTRY
    $bytes[6] = 16; $bytes[7] = 16; $bytes[10] = 1; $bytes[12] = 32
    $bytes[14] = 0x68; $bytes[15] = 0x04 # 1128 bytes
    $bytes[18] = 22 # offset 22
    # BITMAPINFOHEADER at 22
    $bytes[22] = 40
    $bytes[26] = 16
    $bytes[30] = 32 # 2 * 16
    $bytes[34] = 1
    $bytes[36] = 32
    # AND mask at 6 + 16 + 40 + 1024 = 1086..1149 -> all 0xFF (transparent)
    for ($i = 1086; $i -lt $bytes.Length; $i++) {
        $bytes[$i] = 0xFF
    }
    [System.IO.File]::WriteAllBytes($OutPath, $bytes)
}

function Set-RegTweak {
    param(
        [ref]$Manifest,
        [string]$Path,
        [string]$Name,
        [string]$Type,
        $Value,
        [string]$Desc
    )

    if ($DryRun) {
        Write-Host "[DryRun] $Desc -> Set $Path '$Name' ($Type) = $Value"
        return
    }

    $keyCreated = $false
    if (-not (Test-Path $Path)) {
        New-Item -Path $Path -Force | Out-Null
        $keyCreated = $true
    }

    $idx = Find-ManifestIndex $Manifest.Value $Path $Name
    if ($idx -lt 0) {
        $existed = $false
        $oldType = ""
        $oldVal = $null
        try {
            $regKey = Get-Item -Path $Path
            if ($null -ne $regKey.GetValue($Name, $null, 'DoNotExpandEnvironmentNames')) {
                $existed = $true
                $oldVal = $regKey.GetValue($Name, $null, 'DoNotExpandEnvironmentNames')
                $oldType = $regKey.GetValueKind($Name).ToString()
            }
        } catch {
            $existed = $false
        }

        $Manifest.Value += [PSCustomObject]@{
            path       = $Path
            name       = $Name
            existed    = $existed
            keyCreated = $keyCreated
            type       = $oldType
            value      = $oldVal
        }
    }

    New-ItemProperty -Path $Path -Name $Name -PropertyType $Type -Value $Value -Force | Out-Null
    Write-Host "Applied: $Desc"
}

function Get-RegValue([string]$Path, [string]$Name) {
    if (-not (Test-Path $Path)) { return $null }
    try {
        $k = Get-Item -Path $Path
        return $k.GetValue($Name, $null)
    } catch {
        return $null
    }
}

function Do-Status {
    $checks = @(
        @{ Name = "Shortcut arrows removed (HKLM)"; Path = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Shell Icons"; Val = "29"; Expected = "$BlankIcoPath,0" },
        @{ Name = "Widgets policy disabled (HKLM)"; Path = "HKLM:\SOFTWARE\Policies\Microsoft\Dsh"; Val = "AllowNewsAndInterests"; Expected = 0 },
        @{ Name = "End Task in context menu"; Path = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\TaskbarDeveloperSettings"; Val = "TaskbarEndTask"; Expected = 1 },
        @{ Name = "Hide Explorer Home"; Path = "HKCU:\Software\Classes\CLSID\{f874310e-b6b7-47dc-bc84-b9e6b38f5903}"; Val = "System.IsPinnedToNameSpaceTree"; Expected = 0 },
        @{ Name = "Hide Explorer Gallery"; Path = "HKCU:\Software\Classes\CLSID\{e88865ea-0e1c-4e20-9aa6-edcd0212c87c}"; Val = "System.IsPinnedToNameSpaceTree"; Expected = 0 },
        @{ Name = "Hide Explorer OneDrive"; Path = "HKCU:\Software\Classes\CLSID\{018D5C66-4533-4307-9B53-224DE2ED1FE6}"; Val = "System.IsPinnedToNameSpaceTree"; Expected = 0 },
        @{ Name = "Hide Desktop Recycle Bin"; Path = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel"; Val = "{645FF040-5081-101B-9F08-00AA002F954E}"; Expected = 1 }
    )

    foreach ($c in $checks) {
        $cur = Get-RegValue $c.Path $c.Val
        if ($null -ne $cur -and "$cur" -eq "$($c.Expected)") {
            Write-Host "[APPLIED]     $($c.Name)"
        } else {
            Write-Host "[NOT APPLIED] $($c.Name)"
        }
    }

    $docs = [Environment]::GetFolderPath('MyDocuments')
    $profiles = @(
        (Join-Path $docs "WindowsPowerShell\Microsoft.PowerShell_profile.ps1"),
        (Join-Path $docs "PowerShell\Microsoft.PowerShell_profile.ps1")
    )
    foreach ($p in $profiles) {
        $hasBlock = $false
        if (Test-Path $p) {
            $txt = Get-Content -Path $p -Raw -ErrorAction SilentlyContinue
            if ($txt -match '# >>> (Canopy|MacShell) >>>') { $hasBlock = $true }
        }
        if ($hasBlock) {
            Write-Host "[APPLIED]     Profile block in $p"
        } else {
            Write-Host "[NOT APPLIED] Profile block in $p"
        }
    }
    Write-Host "Undo manifest: $UndoPath (exists=$(Test-Path $UndoPath))"
}

function Do-Apply {
    $isAdmin = Test-IsAdmin
    $manifest = Load-UndoManifest

    if ($RestorePoint) {
        if (-not $isAdmin) {
            Write-Warning "Skipping -RestorePoint (requires Administrator)."
        } elseif ($DryRun) {
            Write-Host "[DryRun] Would create System Restore Point 'Pre-Canopy'"
        } else {
            Checkpoint-Computer -Description "Pre-Canopy" -RestorePointType "MODIFY_SETTINGS"
            Write-Host "Created System Restore Point 'Pre-Canopy'"
        }
    }

    # 1 & 2: HKLM tweaks
    if (-not $isAdmin) {
        Write-Warning "Not elevated: skipping HKLM tweaks (shortcut arrows, Widgets policy). Rerun elevated as: powershell -File `"$PSCommandPath`" apply"
        if ($DryRun) {
            Write-Host "[DryRun] (Would apply HKLM shortcut arrows -> $BlankIcoPath,0 if elevated)"
            Write-Host "[DryRun] (Would apply HKLM AllowNewsAndInterests = 0 if elevated)"
        }
    } else {
        Write-BlankIco $BlankIcoPath
        Set-RegTweak ([ref]$manifest) "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Shell Icons" "29" "String" "$BlankIcoPath,0" "Remove desktop shortcut arrows"
        Set-RegTweak ([ref]$manifest) "HKLM:\SOFTWARE\Policies\Microsoft\Dsh" "AllowNewsAndInterests" "DWord" 0 "Hide Windows Widgets policy"
    }

    # 3: End Task in context menu
    Set-RegTweak ([ref]$manifest) "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\TaskbarDeveloperSettings" "TaskbarEndTask" "DWord" 1 "Enable End Task in context menu"

    # 4: Hide Home / Gallery / OneDrive in Explorer nav pane
    Set-RegTweak ([ref]$manifest) "HKCU:\Software\Classes\CLSID\{f874310e-b6b7-47dc-bc84-b9e6b38f5903}" "System.IsPinnedToNameSpaceTree" "DWord" 0 "Hide Explorer Home"
    Set-RegTweak ([ref]$manifest) "HKCU:\Software\Classes\CLSID\{e88865ea-0e1c-4e20-9aa6-edcd0212c87c}" "System.IsPinnedToNameSpaceTree" "DWord" 0 "Hide Explorer Gallery"
    Set-RegTweak ([ref]$manifest) "HKCU:\Software\Classes\CLSID\{018D5C66-4533-4307-9B53-224DE2ED1FE6}" "System.IsPinnedToNameSpaceTree" "DWord" 0 "Hide OneDrive in nav pane"

    # 5: Hide Recycle Bin on desktop
    Set-RegTweak ([ref]$manifest) "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel" "{645FF040-5081-101B-9F08-00AA002F954E}" "DWord" 1 "Hide desktop Recycle Bin"

    # 6: Theme
    if ($Theme -ne "leave") {
        $lightVal = 0
        if ($Theme -eq "light") { $lightVal = 1 }
        Set-RegTweak ([ref]$manifest) "HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize" "AppsUseLightTheme" "DWord" $lightVal "Set Apps theme ($Theme)"
        Set-RegTweak ([ref]$manifest) "HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize" "SystemUsesLightTheme" "DWord" $lightVal "Set System theme ($Theme)"
    } else {
        Write-Host "Skipped: Theme (-Theme leave)"
    }

    # 7: Cursors
    if ($CursorsPath) {
        if (-not (Test-Path $CursorsPath)) {
            Write-Warning "CursorsPath not found: $CursorsPath"
        } else {
            $map = @{
                "Pointer"      = "Arrow"
                "Help"         = "Help"
                "Work"         = "AppStarting"
                "Busy"         = "Wait"
                "Cross"        = "Crosshair"
                "Text"         = "IBeam"
                "Handwriting"  = "NWPen"
                "Unavailable"  = "No"
                "Unavailiable" = "No"
                "Vert"         = "SizeNS"
                "Horz"         = "SizeWE"
                "Dgn1"         = "SizeNWSE"
                "Dgn2"         = "SizeNESW"
                "Move"         = "SizeAll"
                "Alternate"    = "UpArrow"
                "Link"         = "Hand"
            }
            $appliedAny = $false
            foreach ($k in $map.Keys) {
                $regVal = $map[$k]
                foreach ($ext in @(".cur", ".ani")) {
                    $cand = Join-Path $CursorsPath "$k$ext"
                    if (Test-Path $cand) {
                        Set-RegTweak ([ref]$manifest) "HKCU:\Control Panel\Cursors" $regVal "ExpandString" $cand "Set cursor $regVal"
                        $appliedAny = $true
                        break
                    }
                }
            }
            if ($appliedAny -and -not $DryRun) {
                Invoke-SpiSetCursors
            }
        }
    } else {
        Write-Host "Skipped: Cursors (pass -CursorsPath <dir> with ful1e5 cursors to install)"
    }

    # 8: MacType info only
    Write-Host "Info: MacType font rendering is optional and off by default (can break some apps). Install manually if desired."

    # 9: Terminal profile + execution policy
    if (Test-Path $ProfileSrcPath) {
        $profileBody = (Get-Content -Path $ProfileSrcPath -Raw -Encoding UTF8).TrimEnd()
        $block = "# >>> Canopy >>>`r`n$profileBody`r`n# <<< Canopy <<<"
        $docs = [Environment]::GetFolderPath('MyDocuments')
        $targets = @(
            (Join-Path $docs "WindowsPowerShell\Microsoft.PowerShell_profile.ps1"),
            (Join-Path $docs "PowerShell\Microsoft.PowerShell_profile.ps1")
        )

        foreach ($tp in $targets) {
            if ($DryRun) {
                Write-Host "[DryRun] Would insert Canopy block into $tp"
                continue
            }
            $dir = Split-Path -Parent $tp
            if (-not (Test-Path $dir)) {
                New-Item -ItemType Directory -Path $dir -Force | Out-Null
            }
            $created = -not (Test-Path $tp)
            if ((Find-ManifestIndex $manifest "PROFILE" $tp) -lt 0) {
                $manifest += [PSCustomObject]@{
                    path       = "PROFILE"
                    name       = $tp
                    existed    = (-not $created)
                    keyCreated = $created
                    type       = "ProfileBlock"
                    value      = ""
                }
            }
            $existing = ""
            if (-not $created) {
                $existing = Get-Content -Path $tp -Raw -Encoding UTF8
                if ($null -eq $existing) { $existing = "" }
            }
            $pattern = '(?s)# >>> (Canopy|MacShell) >>>.*?# <<< \1 <<<'
            if ($existing -match $pattern) {
                $updated = [regex]::Replace($existing, $pattern, $block.Replace('$', '$$'))
            } elseif ($existing.Trim().Length -gt 0) {
                $updated = $existing.TrimEnd() + "`r`n`r`n" + $block + "`r`n"
            } else {
                $updated = $block + "`r`n"
            }
            Set-Content -Path $tp -Value $updated -Encoding UTF8
            Write-Host "Applied: Updated PowerShell profile $tp"
        }

        $oldPolicy = (Get-ExecutionPolicy -Scope CurrentUser).ToString()
        if ($DryRun) {
            Write-Host "[DryRun] Would set CurrentUser ExecutionPolicy to RemoteSigned (currently $oldPolicy)"
        } else {
            if ((Find-ManifestIndex $manifest "EXECPOLICY" "CurrentUser") -lt 0) {
                $manifest += [PSCustomObject]@{
                    path       = "EXECPOLICY"
                    name       = "CurrentUser"
                    existed    = $true
                    keyCreated = $false
                    type       = "ExecPolicy"
                    value      = $oldPolicy
                }
            }
            if ($oldPolicy -ne "RemoteSigned" -and $oldPolicy -ne "Bypass" -and $oldPolicy -ne "Unrestricted") {
                Set-ExecutionPolicy -Scope CurrentUser -ExecutionPolicy RemoteSigned -Force
                Write-Host "Applied: Set CurrentUser ExecutionPolicy to RemoteSigned"
            }
        }
    }

    # 10: Wallpaper
    if ($Wallpaper) {
        if (-not (Test-Path $Wallpaper)) {
            Write-Warning "Wallpaper file not found: $Wallpaper"
        } else {
            $fullWp = (Resolve-Path $Wallpaper).Path
            Set-RegTweak ([ref]$manifest) "HKCU:\Control Panel\Desktop" "WallPaper" "String" $fullWp "Set wallpaper"
            if (-not $DryRun) {
                Invoke-SpiSetWallpaper $fullWp
            }
        }
    } else {
        Write-Host "Skipped: Wallpaper (pass -Wallpaper <file> to set)"
    }

    Save-UndoManifest $manifest
    Write-Host ""
    Write-Host "Note: Explorer needs a restart for shortcut arrow removal and nav pane changes. Pass -RestartExplorer to restart it."
    if ($RestartExplorer) {
        if ($DryRun) {
            Write-Host "[DryRun] Would restart explorer.exe"
        } else {
            Stop-Process -Name explorer -Force -ErrorAction SilentlyContinue
        }
    }
}

function Do-Undo {
    if (-not (Test-Path $UndoPath)) {
        Write-Host "Nothing to undo: $UndoPath does not exist."
        return
    }
    $manifest = Load-UndoManifest
    $hadCursorChange = $false
    $hadWallpaperChange = $false
    $restoredWallpaper = ""
    $skippedHklm = $false

    # Reverse order so created keys are cleaned up properly
    for ($i = $manifest.Count - 1; $i -ge 0; $i--) {
        $item = $manifest[$i]
        if ($item.path -eq "PROFILE") {
            $tp = $item.name
            if ($DryRun) {
                Write-Host "[DryRun] Would revert profile $tp"
                continue
            }
            if (Test-Path $tp) {
                if ($item.keyCreated) {
                    Remove-Item -Path $tp -Force -ErrorAction SilentlyContinue
                } else {
                    $txt = Get-Content -Path $tp -Raw -Encoding UTF8
                    if ($txt) {
                        $cleaned = [regex]::Replace($txt, '(?s)\r?\n?# >>> (Canopy|MacShell) >>>.*?# <<< \1 <<<\r?\n?', '')
                        Set-Content -Path $tp -Value $cleaned -Encoding UTF8
                    }
                }
            }
            Write-Host "Reverted: Profile $tp"
            continue
        }

        if ($item.path -eq "EXECPOLICY") {
            if ($DryRun) {
                Write-Host "[DryRun] Would restore CurrentUser ExecutionPolicy to $($item.value)"
            } else {
                Set-ExecutionPolicy -Scope CurrentUser -ExecutionPolicy $item.value -Force -ErrorAction SilentlyContinue
                Write-Host "Reverted: ExecutionPolicy -> $($item.value)"
            }
            continue
        }

        if ($item.path -like "HKLM:*" -and -not (Test-IsAdmin)) {
            Write-Warning "Skipping HKLM undo for $($item.path)\$($item.name) (not elevated)."
            $skippedHklm = $true
            continue
        }

        if ($item.path -eq "HKCU:\Control Panel\Cursors") { $hadCursorChange = $true }
        if ($item.path -eq "HKCU:\Control Panel\Desktop" -and $item.name -eq "WallPaper") {
            $hadWallpaperChange = $true
            $restoredWallpaper = "$($item.value)"
        }

        if ($DryRun) {
            Write-Host "[DryRun] Would restore $($item.path)\$($item.name) (existed=$($item.existed))"
            continue
        }

        if ($item.existed) {
            if (-not (Test-Path $item.path)) {
                New-Item -Path $item.path -Force | Out-Null
            }
            New-ItemProperty -Path $item.path -Name $item.name -PropertyType $item.type -Value $item.value -Force | Out-Null
        } else {
            Remove-ItemProperty -Path $item.path -Name $item.name -ErrorAction SilentlyContinue
            if ($item.keyCreated -and (Test-Path $item.path)) {
                $k = Get-Item -Path $item.path
                if ($k.ValueCount -eq 0 -and $k.SubKeyCount -eq 0) {
                    Remove-Item -Path $item.path -Force -ErrorAction SilentlyContinue
                }
            }
        }
        Write-Host "Reverted: $($item.path)\$($item.name)"
    }

    if (-not $DryRun) {
        if ($hadCursorChange) { Invoke-SpiSetCursors }
        if ($hadWallpaperChange -and $restoredWallpaper) { Invoke-SpiSetWallpaper $restoredWallpaper }
        if ($skippedHklm) {
            Write-Warning "Some HKLM entries were skipped; keeping $UndoPath for an elevated retry."
        } else {
            Remove-Item -Path $UndoPath -Force -ErrorAction SilentlyContinue
            Write-Host "Undo complete; removed $UndoPath"
        }
    }

    if ($RestartExplorer) {
        if ($DryRun) {
            Write-Host "[DryRun] Would restart explorer.exe"
        } else {
            Stop-Process -Name explorer -Force -ErrorAction SilentlyContinue
        }
    }
}

switch ($Action) {
    "status" { Do-Status }
    "apply"  { Do-Apply }
    "undo"   { Do-Undo }
}
