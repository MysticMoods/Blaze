$ErrorActionPreference = "Stop"

$installDir = "$env:LOCALAPPDATA\Blaze"
Write-Host "=========================================="
Write-Host " Installing Blaze Programming Language..."
Write-Host "=========================================="
Write-Host ""
Write-Host "Target Directory: $installDir"

# Create directory
if (!(Test-Path $installDir)) {
    New-Item -ItemType Directory -Force -Path $installDir | Out-Null
}

# Copy executable
$scriptPath = $PSScriptRoot
if (!(Test-Path "$scriptPath\blaze.exe")) {
    Write-Error "blaze.exe not found! Please make sure it is in the same folder as this installer."
    exit 1
}

Copy-Item -Path "$scriptPath\blaze.exe" -Destination "$installDir\blaze.exe" -Force
if (Test-Path "$scriptPath\blazew.exe") {
    Copy-Item -Path "$scriptPath\blazew.exe" -Destination "$installDir\blazew.exe" -Force
}
if (Test-Path "$scriptPath\blaze.ico") {
    Copy-Item -Path "$scriptPath\blaze.ico" -Destination "$installDir\blaze.ico" -Force
}
Write-Host " [OK] Copied executable."

# Add to PATH
$userPath = [Environment]::GetEnvironmentVariable("PATH", "User")
if ($userPath -notmatch [regex]::Escape($installDir)) {
    $newPath = $userPath + ";" + $installDir
    [Environment]::SetEnvironmentVariable("PATH", $newPath, "User")
    Write-Host " [OK] Added Blaze to your PATH."
} else {
    Write-Host " [OK] Blaze is already in your PATH."
}

# Create Start Menu Shortcut for IDLE
$wshShell = New-Object -ComObject WScript.Shell
$shortcutPath = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Blaze IDLE.lnk"
$shortcut = $wshShell.CreateShortcut($shortcutPath)
$shortcut.TargetPath = "$installDir\blazew.exe"
$shortcut.Arguments = ""
$shortcut.IconLocation = "$installDir\blaze.exe, 0"
$shortcut.Description = "Blaze Programming Language IDLE"
$shortcut.WorkingDirectory = "$env:USERPROFILE"
$shortcut.Save()
Write-Host " [OK] Created Start Menu shortcut for IDLE."

# File Association for .bl files
Write-Host " [OK] Associating .bl files with Blaze..."
New-Item -Path "HKCU:\Software\Classes\.bl" -Force | Out-Null
Set-ItemProperty -Path "HKCU:\Software\Classes\.bl" -Name "(default)" -Value "BlazeScript"

New-Item -Path "HKCU:\Software\Classes\BlazeScript" -Force | Out-Null
Set-ItemProperty -Path "HKCU:\Software\Classes\BlazeScript" -Name "(default)" -Value "Blaze Script File"
New-Item -Path "HKCU:\Software\Classes\BlazeScript\DefaultIcon" -Force | Out-Null
Set-ItemProperty -Path "HKCU:\Software\Classes\BlazeScript\DefaultIcon" -Name "(default)" -Value "$installDir\blaze.exe,0"

New-Item -Path "HKCU:\Software\Classes\BlazeScript\shell\open\command" -Force | Out-Null
Set-ItemProperty -Path "HKCU:\Software\Classes\BlazeScript\shell\open\command" -Name "(default)" -Value "`"$installDir\blaze.exe`" run `"%1`""

Write-Host ""
Write-Host "=========================================="
Write-Host " INSTALLATION COMPLETE!"
Write-Host "=========================================="
Write-Host "You can now:"
Write-Host "1. Type 'blaze run <file.bl>' in any new terminal."
Write-Host "2. Double-click any .bl file to run it."
Write-Host "3. Search for 'Blaze IDLE' in your Windows Start Menu."
Write-Host ""
