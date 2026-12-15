$sedContent = @"
[Version]
Class=IEXPRESS
SEDVersion=3
[Options]
PackagePurpose=InstallApp
ShowInstallProgramWindow=0
HideExtractAnimation=1
UseLongFileName=1
InsideCompressed=0
CAB_FixedSize=0
CAB_ResvCodeSize=0
RebootMode=N
InstallPrompt=%InstallPrompt%
DisplayLicense=%DisplayLicense%
FinishMessage=%FinishMessage%
TargetName=%TargetName%
FriendlyName=%FriendlyName%
AppLaunched=%AppLaunched%
PostInstallCmd=%PostInstallCmd%
AdminQuietInstCmd=%AdminQuietInstCmd%
UserQuietInstCmd=%UserQuietInstCmd%
SourceFiles=SourceFiles

[Strings]
InstallPrompt=
DisplayLicense=
FinishMessage=
TargetName=Blaze_Installer.exe
FriendlyName=Blaze Programming Language
AppLaunched=cmd.exe /c install.bat
PostInstallCmd=<None>
AdminQuietInstCmd=
UserQuietInstCmd=

[SourceFiles]
SourceFiles0=.\

[SourceFiles0]
install.bat=
install.ps1=
blaze.exe=
blazew.exe=
blaze.ico=
"@

Copy-Item -Path "..\target\release\blaze.exe" -Destination "blaze.exe" -Force
Copy-Item -Path "..\target\release\blazew.exe" -Destination "blazew.exe" -Force
Copy-Item -Path "..\blaze.ico" -Destination "blaze.ico" -Force
Set-Content -Path "installer.sed" -Value $sedContent -Encoding Ascii
Write-Host "Creating self-extracting installer..."
Start-Process -FilePath "iexpress.exe" -ArgumentList "/N /Q installer.sed" -Wait -NoNewWindow
Move-Item -Path "Blaze_Installer.exe" -Destination "..\Blaze_Installer.exe" -Force
Write-Host "Installer created at root: Blaze_Installer.exe"
