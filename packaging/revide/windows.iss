; Run ISCC packaging\revide\windows.iss after cargo build --release -p revide.
[Setup]
AppId=dev.getred.revide
AppName=Revide
AppVersion=0.1.0
DefaultDirName={localappdata}\Programs\Revide
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\target
OutputBaseFilename=Revide-Setup
SetupIconFile=..\..\images\revide\revide.ico
UninstallDisplayIcon={app}\revide.exe
ChangesAssociations=yes
Compression=lzma2

[Files]
Source: "..\..\target\release\revide.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Revide"; Filename: "{app}\revide.exe"; WorkingDir: "{userdocs}"

[Registry]
Root: HKCU; Subkey: "Software\Classes\Applications\revide.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Revide"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\revide.exe\shell\open\command"; ValueType: string; ValueData: """{app}\revide.exe"" -- ""%1"""
