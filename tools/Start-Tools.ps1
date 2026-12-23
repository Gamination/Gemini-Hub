# Starts the tool server with this PC's Tailscale address.
#   .\Start-Tools.ps1              start it now
#   .\Start-Tools.ps1 -Install     start it at every Windows sign-in
#   .\Start-Tools.ps1 -Uninstall   stop doing that
param([switch]$Install, [switch]$Uninstall, [switch]$Build)

$link = Join-Path ([Environment]::GetFolderPath('Startup')) 'Gemini Hub tools.lnk'
if ($Uninstall) {
    Remove-Item $link -ErrorAction SilentlyContinue
    "removed from Windows startup"
    return
}
if ($Install) {
    $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
    $shortcut.TargetPath = "conhost.exe"
    $shortcut.Arguments = "--headless powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
    $shortcut.WindowStyle = 7  # minimised
    $shortcut.Save()
    "will start at sign-in: $link"
    return
}

# Only one of these at a time; the hub asks again whenever the server is down.
$mutex = New-Object Threading.Mutex($false, 'Local\GeminiHubTools')
try { $mine = $mutex.WaitOne(0) } catch [Threading.AbandonedMutexException] { $mine = $true }
if (-not $mine -or (Get-Process tools -ErrorAction SilentlyContinue)) {
    "the tool server is already running"
    exit
}

$exe = "$PSScriptRoot\target\release\tools.exe"
$log = "$PSScriptRoot\target\release\tools.log"

function Get-TailscaleUrl {
    $tailscale = "$env:ProgramFiles\Tailscale\tailscale.exe"
    if (-not (Test-Path $tailscale)) { return $null }
    try {
        $raw = & $tailscale status --json 2>$null
        if (-not $raw) { return $null }
        $status = $raw | ConvertFrom-Json
        if ($status.BackendState -eq 'Running' -and $status.Self.DNSName) {
            return "https://$($status.Self.DNSName.TrimEnd('.'))"
        }
    } catch {}
    return $null
}

try {
    # Tailscale may still be connecting right after sign-in.
    $url = $null
    for ($i = 0; $i -lt 60 -and -not $url; $i++) {
        $url = Get-TailscaleUrl
        if (-not $url) { Start-Sleep 2 }
    }
    if ($url) { $env:HUB_PUBLIC_URL = $url }
    else { Write-Warning "Tailscale is not connected: starting the local side only" }

    if ($Build -or -not (Test-Path $exe)) {
        cargo build --release --manifest-path "$PSScriptRoot\Cargo.toml"
        if ($LASTEXITCODE) { throw "the tool server did not build" }
    }

    # Restart it if it ever stops, and keep what it printed.
    "running; its output goes to $log"
    while ($true) {
        if (-not $env:HUB_PUBLIC_URL) {
            $url = Get-TailscaleUrl
            if ($url) { $env:HUB_PUBLIC_URL = $url }
        }
        if ((Get-Item $log -ErrorAction SilentlyContinue).Length -gt 2MB) {
            Move-Item $log "$log.old" -Force -ErrorAction SilentlyContinue
        }
        Add-Content $log "$(Get-Date -Format s) started (public=$($env:HUB_PUBLIC_URL))"
        cmd /c "`"$exe`" >> `"$log`" 2>&1"
        Add-Content $log "$(Get-Date -Format s) stopped with exit code $LASTEXITCODE"
        Start-Sleep 5
    }
}
catch {
    Add-Content $log "$(Get-Date -Format s) launcher error: $_" -ErrorAction SilentlyContinue
    throw
}
finally { $mutex.ReleaseMutex() }
