; Run ISCC packaging\revide\windows.iss after cargo build --release -p revide.
[Setup]
AppId=dev.getred.revide
AppName=Revide
#define RevideVersion GetStringFileInfo(AddBackslash(SourcePath) + "..\..\target\release\revide.exe", "ProductVersion")
AppVersion={#RevideVersion}
VersionInfoVersion={#GetVersionNumbersString(AddBackslash(SourcePath) + "..\..\target\release\revide.exe")}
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
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\licenses\*.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\revide.exe"; DestDir: "{app}"; Flags: ignoreversion

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Icons]
Name: "{userprograms}\Revide"; Filename: "{app}\revide.exe"; Parameters: "--desktop"; WorkingDir: "{userdocs}"
Name: "{userdesktop}\Revide"; Filename: "{app}\revide.exe"; Parameters: "--desktop"; WorkingDir: "{userdocs}"; Tasks: desktopicon

[Registry]
; Advertise Revide in Open With and Default Apps. Windows owns the user's choice.
Root: HKCU; Subkey: "Software\Classes\Applications\revide.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Revide"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\revide.exe\shell\open\command"; ValueType: string; ValueData: """{app}\revide.exe"" --desktop -- ""%1"""
Root: HKCU; Subkey: "Software\Classes\Revide.Text"; ValueType: string; ValueData: "Text Document"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Revide.Text\DefaultIcon"; ValueType: string; ValueData: """{app}\revide.exe"",0"
Root: HKCU; Subkey: "Software\Classes\Revide.Text\shell\open\command"; ValueType: string; ValueData: """{app}\revide.exe"" --desktop -- ""%1"""
Root: HKCU; Subkey: "Software\Classes\.txt\OpenWithProgids"; ValueType: string; ValueName: "Revide.Text"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Revide\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Revide"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Revide\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Open and edit text files with Revide."
Root: HKCU; Subkey: "Software\Revide\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: """{app}\revide.exe"",0"
Root: HKCU; Subkey: "Software\Revide\Capabilities\FileAssociations"; ValueType: string; ValueName: ".txt"; ValueData: "Revide.Text"
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Revide"; ValueData: "Software\Revide\Capabilities"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\revide.exe"; Parameters: "--desktop"; WorkingDir: "{userdocs}"; Flags: nowait; Check: RestartRevide

[Code]
function OpenProcess(Access: Cardinal; Inherit: Boolean; ProcessID: Cardinal): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(Handle: THandle; Timeout: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function RestartRevide: Boolean;
begin
  Result := ExpandConstant('{param:REVIDERESTART|0}') = '1';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  PID: Integer;
  Parent: THandle;
begin
  Result := '';
  PID := StrToIntDef(ExpandConstant('{param:REVIDEPID|0}'), 0);
  if PID <= 0 then Exit;
  Parent := OpenProcess($00100000, False, PID);
  if Parent = 0 then Exit;
  if WaitForSingleObject(Parent, 30000) <> 0 then
    Result := 'Revide is still running.';
  CloseHandle(Parent);
end;
