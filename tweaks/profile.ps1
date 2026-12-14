# MacShell PowerShell profile helpers (compatible with PowerShell 5.1 and 7+)

Remove-Item Alias:ls -Force -ErrorAction SilentlyContinue

function ls {
    $force = $false
    $rest = @()
    foreach ($a in $args) {
        if ($a -eq '-a' -or $a -eq '-la' -or $a -eq '-al') {
            $force = $true
        } else {
            $rest += $a
        }
    }
    if ($force) {
        Get-ChildItem -Force @rest
    } else {
        Get-ChildItem @rest
    }
}

function ll {
    Get-ChildItem -Force @args
}

function open {
    if ($args.Count -eq 0) {
        Invoke-Item '.'
    } else {
        foreach ($item in $args) {
            Invoke-Item $item
        }
    }
}

function pbcopy {
    $input | Set-Clipboard
}

function pbpaste {
    Get-Clipboard
}

function which {
    param([string]$CommandName)
    $cmd = Get-Command $CommandName -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) {
        if ($cmd.Source) { return $cmd.Source }
        return $cmd.Definition
    }
}

function top {
    $ntop = Get-Command ntop -ErrorAction SilentlyContinue
    if ($ntop) {
        & $ntop.Source @args
    } else {
        Get-Process | Sort-Object CPU -Descending | Select-Object -First 20 Id, ProcessName, CPU, @{Name='MemMB';Expression={[math]::Round($_.WorkingSet64 / 1MB, 1)}} | Format-Table -AutoSize
    }
}

function prompt {
    $user = $env:USERNAME
    if (-not $user) { $user = 'user' }
    $hostName = $env:COMPUTERNAME
    if (-not $hostName) { $hostName = 'win' }
    $loc = (Get-Location).Path
    if ($loc -eq $HOME) {
        $dir = '~'
    } else {
        $leaf = Split-Path -Leaf $loc
        if ($leaf) { $dir = $leaf } else { $dir = $loc }
    }
    "$user@$hostName $dir % "
}
