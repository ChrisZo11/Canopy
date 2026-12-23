#ifndef MyAppVersion
  #define MyAppVersion "0.5.0"
#endif

[Setup]
AppId={{7C4B9E21-5F8A-4D3C-A1E6-8B2F0C94D7A3}
AppName=Canopy
AppVersion={#MyAppVersion}
AppVerName=Canopy {#MyAppVersion}
AppPublisher=ChrisZo11
AppPublisherURL=https://github.com/ChrisZo11/Canopy
AppSupportURL=https://github.com/ChrisZo11/Canopy/issues
AppUpdatesURL=https://github.com/ChrisZo11/Canopy/releases
DefaultDirName={localappdata}\Programs\Canopy
DefaultGroupName=Canopy
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
OutputDir=..\dist
OutputBaseFilename=Canopy-Setup
SetupIconFile=..\assets\canopy.ico
UninstallDisplayIcon={app}\canopy.exe
LicenseFile=..\LICENSE
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "startup"; Description: "Start Canopy automatically when Windows starts"; GroupDescription: "Additional options:"; Flags: unchecked
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional options:"; Flags: unchecked

[Files]
Source: "..\target\release\canopy.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\tweaks\*"; DestDir: "{app}\tweaks"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\Canopy"; Filename: "{app}\canopy.exe"
Name: "{group}\Start Canopy Shell"; Filename: "{app}\canopy.exe"; Parameters: "--shell"
Name: "{group}\Restore Windows Taskbar"; Filename: "{app}\canopy.exe"; Parameters: "--restore"
Name: "{group}\Uninstall Canopy"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Canopy"; Filename: "{app}\canopy.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Canopy"; ValueData: """{app}\canopy.exe"" --shell"; Tasks: startup; Flags: uninsdeletevalue

[Run]
Filename: "{app}\canopy.exe"; Description: "Open Canopy Launcher"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM canopy.exe"; Flags: runhidden; RunOnceId: "StopCanopy"
Filename: "{app}\canopy.exe"; Parameters: "--restore"; Flags: runhidden; RunOnceId: "RestoreTaskbar"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM canopy.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM macshell.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;
