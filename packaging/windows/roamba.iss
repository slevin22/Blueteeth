; Roamba installer for Windows (docs/packaging.md): Inno Setup 6, per user,
; no admin. Built by packaging\build-release.ps1, which passes:
;   /DAppVersion=<service version>  /DStageDir=<folder with the programs,
;   licences and firmware\<board>\*.uf2>  /DOutputDir=<where the setup goes>
#ifndef AppVersion
  #error Build this with packaging\build-release.ps1 (AppVersion isn't defined)
#endif
#ifndef StageDir
  #error StageDir isn't defined
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

#define UsbipReleases "https://github.com/vadimgrn/usbip-win2/releases"
#define RunKey "Software\Microsoft\Windows\CurrentVersion\Run"
; The tray's own Run value (tray/src/platform.rs), so its menu and this agree.
#define RunValue "Roamba tray"

[Setup]
AppId={{AF94493A-D346-40D6-9023-A29058B62E2B}
AppName=Roamba
AppVersion={#AppVersion}
AppVerName=Roamba {#AppVersion}
AppPublisher=Roamba
VersionInfoVersion={#AppVersion}
; Per user, no admin: %LOCALAPPDATA%\Programs\Roamba.
PrivilegesRequired=lowest
DefaultDirName={autopf}\Roamba
DisableProgramGroupPage=yes
DisableDirPage=auto
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=Roamba-{#AppVersion}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
LicenseFile={#StageDir}\LICENSE.txt
UninstallDisplayName=Roamba
UninstallDisplayIcon={app}\roamba-tray.exe
CloseApplications=yes
; Signing later (docs/packaging.md): SignTool=<name> here signs the setup
; and the uninstaller; build-release.ps1 would sign the two programs first.

[Tasks]
Name: "autostart"; Description: "Start Roamba when I sign in to Windows"; GroupDescription: "Start-up:"

[Files]
Source: "{#StageDir}\roamba-service.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\roamba-tray.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\firmware\*"; DestDir: "{app}\firmware"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist

[InstallDelete]
; Firmware from an earlier version, so a board dropped from a release
; doesn't linger.
Type: filesandordirs; Name: "{app}\firmware"

[Icons]
Name: "{autoprograms}\Roamba"; Filename: "{app}\roamba-tray.exe"; Parameters: "--open"; Comment: "Open the Roamba window"
Name: "{autoprograms}\Roamba tray icon"; Filename: "{app}\roamba-tray.exe"; Comment: "Roamba's icon in the notification area"

[Registry]
Root: HKCU; Subkey: "{#RunKey}"; ValueType: string; ValueName: "{#RunValue}"; ValueData: """{app}\roamba-tray.exe"""; Tasks: autostart

[Run]
; The tray starts the service when it doesn't answer (docs/packaging.md).
Filename: "{app}\roamba-tray.exe"; Description: "Start Roamba now"; Flags: postinstall nowait skipifsilent
Filename: "{#UsbipReleases}"; Description: "Open the usbip-win2 download page (needed to attach devices)"; Flags: postinstall shellexec skipifsilent; Check: not UsbipInstalled

[UninstallDelete]
Type: dirifempty; Name: "{app}"

[Code]
const
  UsbipExe = '{commonpf64}\USBip\usbip.exe';

function UsbipInstalled: Boolean;
begin
  Result := FileExists(ExpandConstant(UsbipExe));
end;

{ Stops this user's Roamba tray and service, so their files can be replaced
  or removed. }
procedure StopRoamba;
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM roamba-tray.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM roamba-service.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

procedure InitializeWizard;
begin
  if not UsbipInstalled then
    CreateOutputMsgPage(wpSelectTasks,
      'usbip-win2 isn''t installed',
      'Roamba shows devices in Windows through usbip-win2.',
      'usbip-win2 wasn''t found on this PC (' + ExpandConstant(UsbipExe) + ').' + #13#10#13#10 +
      'Roamba installs and runs without it, but devices only appear in Windows once it is ' +
      'installed. Its installer needs administrator rights; get it from:' + #13#10#13#10 +
      '{#UsbipReleases}' + #13#10#13#10 +
      'You can open that page at the end of this setup.');
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRoamba;
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    StopRoamba;
    { Also when the tray's own menu turned start-up on after installing. }
    RegDeleteValue(HKEY_CURRENT_USER, '{#RunKey}', '{#RunValue}');
  end;
  if (CurUninstallStep = usPostUninstall) and not UninstallSilent then
    MsgBox('Roamba is removed. Your settings, pairings and keys are kept in ' +
      ExpandConstant('{commonappdata}') + '\Roamba and ' + ExpandConstant('{localappdata}') +
      '\Roamba; delete those folders to remove them too.', mbInformation, MB_OK);
end;
