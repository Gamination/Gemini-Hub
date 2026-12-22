# Starts the tool server with this PC's Tailscale address.
#   .\Start-Tools.ps1              start it now
#   .\Start-Tools.ps1 -Install     start it at every Windows sign-in
#   .\Start-Tools.ps1 -Uninstall   stop doing that
param([switch]$Install, [switch]$Uninstall)

$link = Join-Path ([Environment]::GetFolderPath('Startup')) 'Gemini Hub tools.lnk'
if ($Uninstall) {
    Remove-Item $link -ErrorAction SilentlyContinue
    "removed from Windows startup"
    return
}
if ($Install) {
    $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
    $shortcut.TargetPath = "powershell.exe"
    $shortcut.Arguments = "-NoExit -NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
    $shortcut.WindowStyle = 7  # minimised
    $shortcut.Save()
    "will start at sign-in: $link"
    return
}

if (Get-Process tools -ErrorAction SilentlyContinue) {
    "the tool server is already running"
    return
}

# Tailscale may still be connecting right after sign-in.
$tailscale = "$env:ProgramFiles\Tailscale\tailscale.exe"
$name = $null
for ($i = 0; $i -lt 60 -and -not $name; $i++) {
    $status = & $tailscale status --json 2>$null | ConvertFrom-Json
    if ($status.BackendState -eq 'Running') { $name = $status.Self.DNSName.TrimEnd('.') }
    else { Start-Sleep 2 }
}
if ($name) { $env:HUB_PUBLIC_URL = "https://$name" }
else { Write-Warning "Tailscale is not connected: starting the local side only" }

cargo run --release --manifest-path "$PSScriptRoot\Cargo.toml"
