[Setup]
AppId=dev.madrazaldi.patina.desktop
AppName=Patina
AppVersion={#Version}
DefaultDirName={localappdata}\Programs\Patina
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputBaseFilename={#PackageName}-setup
OutputDir={#Root}
UninstallDisplayIcon={app}\patina.exe
[Files]
Source: "{#Root}\target\x86_64-pc-windows-msvc\release\patina.exe"; DestDir: "{app}"; Flags: ignoreversion
[Icons]
Name: "{userprograms}\Patina"; Filename: "{app}\patina.exe"
