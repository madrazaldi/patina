; The Windows installer (Inno Setup 6):
;   iscc /DVersion=0.4.0 /DBinary=target\release\patina.exe /DIcon=patina.ico /O<out dir> tools\package\windows.iss
; Installs for the current user, without administrator rights, unless asked otherwise.
[Setup]
AppId={{8B0A3B56-5C0E-4F0B-9C55-7D4B1E7C9A10}
AppName=Patina
AppVersion={#Version}
AppPublisher=Patina contributors
AppPublisherURL=https://github.com/madrazaldi/patina
DefaultDirName={autopf}\Patina
DefaultGroupName=Patina
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputBaseFilename=Patina-{#Version}-x86_64-setup
SetupIconFile={#Icon}
UninstallDisplayIcon={app}\patina.ico
LicenseFile=..\..\LICENSE-MIT
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Binary}"; DestDir: "{app}"; DestName: "patina.exe"; Flags: ignoreversion
Source: "{#Icon}"; DestDir: "{app}"; DestName: "patina.ico"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"

[Icons]
Name: "{autoprograms}\Patina"; Filename: "{app}\patina.exe"; IconFilename: "{app}\patina.ico"
Name: "{autodesktop}\Patina"; Filename: "{app}\patina.exe"; IconFilename: "{app}\patina.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\patina.exe"; Description: "{cm:LaunchProgram,Patina}"; Flags: nowait postinstall skipifsilent
