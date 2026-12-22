# Run as administrator. Add -Uninstall to remove. Restart Firefox afterwards.
param([switch]$Uninstall)
$ff = "C:\Program Files\Firefox Developer Edition"
if ($Uninstall) {
    Remove-Item "$ff\splitN.cfg", "$ff\defaults\pref\autoconfig.js"
} else {
    if (Test-Path "$ff\defaults\pref\autoconfig.js") {
        if (-not (Select-String -Quiet -Path "$ff\defaults\pref\autoconfig.js" -SimpleMatch "splitN.cfg")) {
            throw "Another autoconfig.js already exists; not overwriting it."
        }
    }
    Copy-Item "$PSScriptRoot\splitN.cfg" $ff
    Copy-Item "$PSScriptRoot\autoconfig.js" "$ff\defaults\pref"
}
