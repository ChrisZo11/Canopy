#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

[Setup]
AppId={{9E5A3D4C-7C1E-4A2B-B4E8-2D9C6F1A8E3B}
AppName=MacShell
AppVersion={#MyAppVersion}
AppVerName=MacShell {#MyAppVersion}
AppPublisher=ChrisZo11
AppPublisherURL=https://github.com/ChrisZo11/MacShell
AppSupportURL=https://github.com/ChrisZo11/MacShell/issues
AppUpdatesURL=https://github.com/ChrisZo11/MacShell/releases
DefaultDirName={localappdata}\Programs\MacShell
DefaultGroupName=MacShell
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
OutputDir=..\dist
OutputBaseFilename=MacShell-Setup
UninstallDisplayIcon={app}\macshell.exe
LicenseFile=..\LICENSE
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "startup"; Description: "Start MacShell automatically when Windows starts"; GroupDescription: "Additional options:"; Flags: unchecked
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional options:"; Flags: unchecked

[Files]
Source: "..\target\release\macshell.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\tweaks\*"; DestDir: "{app}\tweaks"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\MacShell"; Filename: "{app}\macshell.exe"
Name: "{group}\Restore Windows Taskbar"; Filename: "{app}\macshell.exe"; Parameters: "--restore"
Name: "{group}\Uninstall MacShell"; Filename: "{uninstallexe}"
Name: "{autodesktop}\MacShell"; Filename: "{app}\macshell.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "MacShell"; ValueData: """{app}\macshell.exe"""; Tasks: startup; Flags: uninsdeletevalue

[Run]
Filename: "{app}\macshell.exe"; Description: "Launch MacShell"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM macshell.exe"; Flags: runhidden; RunOnceId: "StopMacShell"
Filename: "{app}\macshell.exe"; Parameters: "--restore"; Flags: runhidden; RunOnceId: "RestoreTaskbar"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM macshell.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;
