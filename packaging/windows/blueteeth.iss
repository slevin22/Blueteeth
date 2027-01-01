; Blueteeth installer for Windows (docs/packaging.md): Inno Setup 6, for the
; whole PC (administrator approval once): the service is a Windows service that
; starts at boot as LocalSystem; the tray runs for whoever signs in. Built by packaging\build-release.ps1, which passes:
;   /DAppVersion=<service version>  /DStageDir=<folder with the programs,
;   licences and firmware\<board>\*.uf2>  /DOutputDir=<where the setup goes>
; and, to bundle usbip-win2 (packaging\windows\usbip-win2.lock):
;   /DUsbipSetup=<its checked installer>  /DUsbipVersion=<x.y.z.w>
;   /DUsbipSha256=<its hash>
; Without UsbipSetup the setup only links to usbip-win2's releases page.
; The version as four numbers at most, as Windows wants it: a dev build's
; number is the fourth.
#ifndef AppNumbers
  #error AppNumbers isn't defined
#endif
#ifndef AppVersion
  #error Build this with packaging\build-release.ps1 (AppVersion isn't defined)
#endif
#ifndef StageDir
  #error StageDir isn't defined
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#ifdef UsbipSetup
  #ifndef UsbipVersion
    #error UsbipVersion isn't defined
  #endif
  #ifndef UsbipSha256
    #error UsbipSha256 isn't defined
  #endif
  #define UsbipPinned UsbipVersion
#else
  #define UsbipPinned "0"
#endif

#define UsbipReleases "https://github.com/vadimgrn/usbip-win2/releases"
#define RunKey "Software\Microsoft\Windows\CurrentVersion\Run"
; The tray's own Run value (tray/src/platform.rs), so its menu and this agree.
#define RunValue "Blueteeth tray"
; The project was called Roam BT, and Roamba before that (docs/rename.md): an
; upgrade over such an install stops its programs and removes its Run value, shortcuts and programs.
#define OldRunValue "Roam BT tray"
; The Windows Firewall rule that lets nodes and servers reach the service.
#define FirewallRule "Blueteeth service"
; Who it lets in: the PC's own networks and private addresses, as another
; subnet or a VPN such as Tailscale (100.64/10) has. Not the internet.
#define FirewallFrom "localsubnet,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,169.254.0.0/16,100.64.0.0/10"
#define OlderRunValue "Roamba tray"
; Where Inno Setup notes this app (its AppId, below) when it is installed.
#define UninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\{AF94493A-D346-40D6-9023-A29058B62E2B}_is1"

[Setup]
AppId={{AF94493A-D346-40D6-9023-A29058B62E2B}
AppName=Blueteeth
AppVersion={#AppVersion}
AppVerName=Blueteeth {#AppVersion}
AppPublisher=Blueteeth
AppPublisherURL=https://github.com/slevin22/Blueteeth
AppSupportURL=https://github.com/slevin22/Blueteeth
AppUpdatesURL=https://github.com/slevin22/Blueteeth/releases
VersionInfoVersion={#AppNumbers}
VersionInfoCompany=Blueteeth
VersionInfoDescription=Blueteeth setup
VersionInfoProductName=Blueteeth
VersionInfoProductVersion={#AppNumbers}
VersionInfoProductTextVersion={#AppVersion}
; For the whole PC: Program Files, and the Blueteeth Windows service (registered
; by blueteeth-service.exe --install-service). Until 2026-12-17 it installed per
; user in %LOCALAPPDATA%\Programs\Blueteeth (0.2.0 and before). Setup runs and
; takes nothing from there: any program of the user's can change it.
PrivilegesRequired=admin
DefaultDirName={autopf}\Blueteeth
; The tray's start-up value is the signed-in user's own (HKCU), as its menu's.
UsedUserAreasWarning=no
DisableProgramGroupPage=yes
; Not asked: outside Program Files any user of the PC could change programs that
; run as SYSTEM. An upgrade keeps the folder there is (see InProgramFiles).
DisableDirPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=Blueteeth-{#AppVersion}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
#ifdef UsbipSetup
; Blueteeth's licence, then usbip-win2's notice (BSD 2-Clause) and source.
LicenseFile={#StageDir}\LICENSE-installer.txt
#else
LicenseFile={#StageDir}\LICENSE.txt
#endif
UninstallDisplayName=Blueteeth
UninstallDisplayIcon={app}\blueteeth-tray.exe
CloseApplications=yes
; Signing later (docs/packaging.md): SignTool=<name> here signs the setup
; and the uninstaller; build-release.ps1 would sign the two programs first.

[Tasks]
Name: "autostart"; Description: "Show the Blueteeth tray icon when I sign in (the service itself always starts with Windows)"; GroupDescription: "Start-up:"; Check: not SelfUpgrade
; Remembered for the next setups, also ones run by the service.
Name: "publicnetworks"; Description: "Also let nodes, other servers and Remote access in on networks Windows marks as Public. Many home networks are marked so. Clear this on a laptop you use on public Wi-Fi."; GroupDescription: "Windows Firewall:"
#ifdef UsbipSetup
Name: "usbip"; Description: "Install usbip-win2 {#UsbipVersion}, which shows Blueteeth's devices in Windows. Windows asks for administrator approval, USB devices restart briefly, and Windows needs a restart afterwards."; GroupDescription: "usbip-win2:"; Check: UsbipOffer(0)
Name: "usbipupdate"; Description: "Update usbip-win2 to {#UsbipVersion} (an older version is installed). Windows asks for administrator approval, USB devices restart briefly, and Windows needs a restart afterwards."; GroupDescription: "usbip-win2:"; Flags: unchecked; Check: UsbipOffer(1)
#endif

[Files]
Source: "{#StageDir}\blueteeth-service.exe"; DestDir: "{app}"; Flags: ignoreversion; AfterInstall: PrepareData
Source: "{#StageDir}\blueteeth-tray.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE-EXCEPTION.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\firmware\*"; DestDir: "{app}\firmware"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist
; The software node (a PC's own Bluetooth adapter as a node): blueteeth-pc,
; Realtek's firmware files unmodified, and their licences (non-commercial use).
Source: "{#StageDir}\software-node\*"; DestDir: "{app}\software-node"; Flags: ignoreversion skipifsourcedoesntexist
#ifdef UsbipSetup
; usbip-win2's signed setup, unchanged; only extracted when it is run.
Source: "{#UsbipSetup}"; DestDir: "{tmp}"; DestName: "usbip-win2-setup.exe"; Flags: dontcopy nocompression
Source: "{#StageDir}\usbip-win2\NOTICE.txt"; DestDir: "{app}\usbip-win2"; Flags: ignoreversion
#endif

[InstallDelete]
; Firmware from an earlier version, so a board dropped from a release
; doesn't linger.
Type: filesandordirs; Name: "{app}\firmware"
; The older names' programs and shortcuts (an upgrade keeps its folder).
Type: files; Name: "{app}\roambt-service.exe"
Type: files; Name: "{app}\roambt-tray.exe"
Type: files; Name: "{autoprograms}\Roam BT.lnk"
Type: files; Name: "{autoprograms}\Roam BT tray icon.lnk"
Type: files; Name: "{app}\roamba-service.exe"
Type: files; Name: "{app}\roamba-tray.exe"
Type: files; Name: "{autoprograms}\Roamba.lnk"
Type: files; Name: "{autoprograms}\Roamba tray icon.lnk"

; Trays that a setup run by the service moved aside, once they have ended
; (one still running stays until the next setup).
Type: files; Name: "{app}\blueteeth-tray.old-*.exe"

[Icons]
Name: "{autoprograms}\Blueteeth"; Filename: "{app}\blueteeth-tray.exe"; Parameters: "--open"; Comment: "Open the Blueteeth window"
Name: "{autoprograms}\Blueteeth tray icon"; Filename: "{app}\blueteeth-tray.exe"; Comment: "Blueteeth's icon in the notification area"

[Registry]
Root: HKCU; Subkey: "{#RunKey}"; ValueType: none; ValueName: "{#OldRunValue}"; Flags: deletevalue
Root: HKCU; Subkey: "{#RunKey}"; ValueType: none; ValueName: "{#OlderRunValue}"; Flags: deletevalue
Root: HKCU; Subkey: "{#RunKey}"; ValueType: string; ValueName: "{#RunValue}"; ValueData: """{app}\blueteeth-tray.exe"""; Tasks: autostart

[Run]
; Lets nodes and the other servers reach the service: a service running as
; SYSTEM gets no "allow access" prompt, so without this rule Windows Firewall
; drops them. Every connection is still checked by key (docs/tunnel.md). For
; the program, not its ports: those can be changed in the window, and it opens
; them only while they are used (docs/packaging.md). The old rule is removed
; first, so upgrades don't stack copies.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""{#FirewallRule}"""; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""{#FirewallRule}"" dir=in action=allow program=""{app}\blueteeth-service.exe"" enable=yes profile={code:FirewallProfiles} remoteip={#FirewallFrom}"; StatusMsg: "Letting nodes reach the Blueteeth service..."; Flags: runhidden waituntilterminated; AfterInstall: RegisterService
Filename: "{app}\blueteeth-tray.exe"; Description: "Show the Blueteeth tray icon now"; Flags: postinstall nowait skipifsilent runasoriginaluser
Filename: "{#UsbipReleases}"; Description: "Open the usbip-win2 download page (needed to attach devices)"; Flags: postinstall shellexec skipifsilent; Check: not UsbipPresent

[UninstallRun]
; Stops and removes the Windows service before its program goes.
Filename: "{app}\blueteeth-service.exe"; Parameters: "--uninstall-service"; RunOnceId: "RemoveService"; Flags: runhidden waituntilterminated
; Bluetooth adapters used as nodes get Windows' own driver again, and the
; certificate that came with the other one goes.
Filename: "{app}\blueteeth-service.exe"; Parameters: "--give-back-adapters"; RunOnceId: "GiveBackAdapters"; Flags: runhidden waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""{#FirewallRule}"""; RunOnceId: "RemoveFirewallRule"; Flags: runhidden waituntilterminated

[UninstallDelete]
Type: files; Name: "{app}\blueteeth-tray.old-*.exe"
Type: files; Name: "{app}\usbip-win2-setup.log"
Type: dirifempty; Name: "{app}\usbip-win2"
Type: dirifempty; Name: "{app}"

[Code]
#include "usbip-win2.isi"

var
  UsbipStateAtStart: Integer;
  UsbipResult: Integer;
  UsbipResultCode: Integer;
  UsbipNeedsRestart: Boolean;
  UsbipMissingPage: TOutputMsgWizardPage;
  RolePage: TInputOptionWizardPage;
  Upgrading: Boolean;          { Blueteeth is installed already }
  TrayStartsNow: Boolean;      { this user's tray starts at sign-in now }
  TrayTaskSet: Boolean;        { the autostart task has been brought in line }
  ServiceWasStopped: Boolean;  { the service is installed, but not running }
  ServiceTakenDown: Boolean;   { this setup stopped the service }
  ServiceFailed: Boolean;      { the service couldn't be registered or started }
  TrayTakenDown: Boolean;      { this setup ended a running tray }
  FilesDone: Boolean;          { everything is installed }
  TrayAside: String;           { where it moved the running tray, if it did }
  DataAside: Boolean;          { a data folder that wasn't administrators' was moved aside }
  DataFailed: Boolean;         { the data folder couldn't be made ready }

{ Run by the Blueteeth service itself, as SYSTEM and with nobody to ask
  ("Check now and upgrade" in the window; service/src/upgrade/system.rs):
  the tray's start-up is a user's own, and usbip-win2 restarts USB devices and
  wants a restart of Windows, so both are left exactly as they are. }
function SelfUpgrade: Boolean;
begin
  Result := ExpandConstant('{param:SELFUPGRADE|0}') = '1';
end;

{ The role this PC had: its role file says client, else a server. }
function WasClient: Boolean;
var
  Text: AnsiString;
begin
  Result := LoadStringFromFile(ExpandConstant('{commonappdata}\Blueteeth\role'), Text) and
    (Pos('client', Lowercase(String(Text))) = 1);
end;

{ The page's choice, or /ROLE=server|client when silent (else the role this
  PC had). }
function RoleWord: String;
begin
  Result := Lowercase(ExpandConstant('{param:ROLE|}'));
  if (Result <> 'server') and (Result <> 'client') then
  begin
    if RolePage.Values[1] then Result := 'client' else Result := 'server';
  end;
end;

{ The network profiles the firewall rule is for. }
function FirewallProfiles(Param: String): String;
begin
  if WizardIsTaskSelected('publicnetworks') then Result := 'any' else Result := 'private,domain';
end;

{ Has the new service program make the data folder ready before the service
  first runs, and note the role (docs/clustering.md, Clients). Anybody may make
  a folder in ProgramData, so one that isn't SYSTEM's or the administrators' is
  moved aside, never handed over: exit code 3 says so. }
procedure PrepareData;
var
  Service: String;
  Code: Integer;
begin
  Service := ExpandConstant('{app}\blueteeth-service.exe');
  if not Exec(Service, '--prepare-install ' + RoleWord, '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Code := -1;
  DataAside := Code = 3;
  { Nobody chose the role that was read from that folder. }
  if DataAside and WizardSilent and (ExpandConstant('{param:ROLE|}') = '') then
  begin
    if not Exec(Service, '--prepare-install server', '', SW_HIDE, ewWaitUntilTerminated, Code) then
      Code := -1;
  end;
  DataFailed := (Code <> 0) and (Code <> 3);
  Log(Format('Data folder made ready: code %d, moved one aside: %d', [Code, Ord(DataAside)]));
end;

{ Whether the service is installed and stopped. SERVICE_STOPPED is state 1
  in sc.exe's answer; if that can't be read, it counts as running. }
function ServiceIsStopped: Boolean;
var
  Code: Integer;
begin
  Result := Exec(ExpandConstant('{cmd}'), '/C ' + ExpandConstant('{sys}\sc.exe') + ' query Blueteeth | ' + ExpandConstant('{sys}\findstr.exe') + ' /R /C:"STATE *: 1 "', '',
    SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

function ServiceExists: Boolean;
begin
  Result := RegKeyExists(HKEY_LOCAL_MACHINE, 'SYSTEM\CurrentControlSet\Services\Blueteeth');
end;

{ Registers (or updates) the Windows service and starts it, unless it was
  stopped when this setup began (docs/packaging.md): a service its owner
  stopped stays so. }
procedure RegisterService;
var
  Parameters: String;
  Code: Integer;
begin
  WizardForm.StatusLabel.Caption := 'Starting the Blueteeth service...';
  Parameters := '--install-service';
  if ServiceWasStopped then
    Parameters := Parameters + ' --leave-stopped';
  if not Exec(ExpandConstant('{app}\blueteeth-service.exe'), Parameters, '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Code := -1;
  ServiceFailed := Code <> 0;
  Log(Format('Service registered: code %d', [Code]));
end;

{ On an upgrade the autostart task starts as the tray's menu left it, not as
  it was at the last setup; choosing it on the page, or tasks on the command
  line, still counts. Once, when the task list is there. }
procedure SetTrayTask;
begin
  if TrayTaskSet or SelfUpgrade then
    Exit;
  TrayTaskSet := True;
  if Upgrading and not TrayStartsNow and (ExpandConstant('{param:TASKS|}') = '') and
     (ExpandConstant('{param:MERGETASKS|}') = '') then
    WizardSelectTasks('!autostart');
end;

function UsbipPresent: Boolean;
var
  Version: String;
begin
  Result := UsbipFind(Version);
end;

{ Whether to offer the install (State 0, missing) or the update (1,
  older) task: usbip-win2's bundled setup is the x64 one. }
function UsbipOffer(State: Integer): Boolean;
begin
#ifdef UsbipSetup
  Result := IsX64OS and (UsbipStateAtStart = State) and not SelfUpgrade;
#else
  Result := False;
#endif
end;

{ Moves the tray's program aside while it runs, which Windows allows, so the
  new one can take its place. The tray sees that and starts the new one itself,
  as its own user (tray/src/renewal.rs), which SYSTEM has no way to do. }
procedure MoveTrayAside;
var
  Tray: String;
begin
  Tray := ExpandConstant('{app}\blueteeth-tray.exe');
  TrayAside := ExpandConstant('{app}\blueteeth-tray.old-') + GetDateTimeString('yyyymmddhhnnss', #0, #0) + '.exe';
  if FileExists(Tray) then
  begin
    if RenameFile(Tray, TrayAside) then
      Log('Moved the tray aside to ' + TrayAside)
    else
      Log('Couldn''t move the tray aside');
  end;
end;

{ Stops the Blueteeth service (the Windows service, waiting until it has; a
  per-user one from before is ended) and the tray, so their files can be
  replaced or removed. }
procedure StopBlueteeth;
var
  Code, Tries: Integer;
begin
  Exec(ExpandConstant('{sys}\net.exe'), 'stop Blueteeth', '', SW_HIDE, ewWaitUntilTerminated, Code);
  { net.exe may give up first, and a service ended by force is started again. }
  Tries := 0;
  while ServiceExists and not ServiceIsStopped and (Tries < 20) do
  begin
    Sleep(500);
    Tries := Tries + 1;
  end;
  if SelfUpgrade then
    MoveTrayAside
  else if Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM blueteeth-tray.exe', '', SW_HIDE, ewWaitUntilTerminated, Code) then
    TrayTakenDown := TrayTakenDown or (Code = 0);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM blueteeth-service.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  { The programs' names from before the renames. }
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM roambt-tray.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM roambt-service.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM roamba-tray.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM roamba-service.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

{ A version as numbers in order: the dev builds of 0.9.8 (0.9.8-dev.3) come
  before 0.9.8 itself. }
function VersionNumbers(Version: String): String;
var
  P: Integer;
begin
  Result := Trim(Version);
  P := Pos('-dev.', Result);
  if P > 0 then
    Result := Copy(Result, 1, P - 1) + '.' + Copy(Result, P + 5, Length(Result))
  else
    Result := Result + '.2147483647';
end;

{ Asks before an older version goes over a newer one. Not in a silent setup,
  nor in one the service runs. }
function MayGoBack: Boolean;
var
  Installed: String;
begin
  Result := True;
  if SelfUpgrade or WizardSilent or
     not RegQueryStringValue(HKEY_LOCAL_MACHINE, '{#UninstallKey}', 'DisplayVersion', Installed) or
     (CompareVersions(VersionNumbers('{#AppVersion}'), VersionNumbers(Installed)) >= 0) then
    Exit;
  Result := MsgBox('Blueteeth ' + Installed + ' is installed, and this is the older {#AppVersion}.' + #13#10#13#10 +
    'An older version may not be able to read the newer one''s settings. It then starts without them: names, ' +
    'rooms and each device''s settings. The file is kept beside the new one, as config.toml.bad.' + #13#10#13#10 +
    'Install the older version all the same?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
end;

function InitializeSetup: Boolean;
var
  Version: String;
begin
  UsbipStateAtStart := UsbipState(UsbipFind(Version), Version, '{#UsbipPinned}');
  UsbipResult := UsbipNotRun;
  UsbipResultCode := 0;
  UsbipNeedsRestart := False;
  Upgrading := RegKeyExists(HKEY_LOCAL_MACHINE, '{#UninstallKey}') or
    RegKeyExists(HKEY_CURRENT_USER, '{#UninstallKey}');
  TrayStartsNow := RegValueExists(HKEY_CURRENT_USER, '{#RunKey}', '{#RunValue}') or
    RegValueExists(HKEY_CURRENT_USER, '{#RunKey}', '{#OldRunValue}') or
    RegValueExists(HKEY_CURRENT_USER, '{#RunKey}', '{#OlderRunValue}');
  TrayTaskSet := False;
  ServiceWasStopped := False;
  ServiceTakenDown := False;
  DataAside := False;
  DataFailed := False;
  ServiceFailed := False;
  TrayTakenDown := False;
  FilesDone := False;
  Result := MayGoBack;
end;

procedure InitializeWizard;
begin
  RolePage := CreateInputOptionPage(wpSelectDir,
    'Server or client',
    'What should this PC do?',
    'A client uses Blueteeth without managing it: it plays the controllers sent to it and runs ' +
    'the nodes plugged into it, and its window only shows how things are. You can change this ' +
    'by running this setup again.',
    True, False);
  RolePage.Add('Server: manages the nodes, controllers and settings (choose this for your first PC)');
  RolePage.Add('Client: joins a cluster of servers and is managed from them');
  RolePage.Values[0] := not WasClient;
  RolePage.Values[1] := WasClient;
  { Shown after installing, only when usbip-win2 still isn't there. }
  UsbipMissingPage := CreateOutputMsgPage(wpInstalling,
    'usbip-win2 isn''t installed',
    'Blueteeth shows devices in Windows through usbip-win2.',
    '');
end;

{ Whether it's installed where only administrators may change programs. }
function InProgramFiles: Boolean;
begin
  Result := Pos(Lowercase(AddBackslash(ExpandConstant('{commonpf}'))), Lowercase(ExpandConstant('{app}'))) = 1;
  if not Result then
    Result := Pos(Lowercase(AddBackslash(ExpandConstant('{commonpf32}'))), Lowercase(ExpandConstant('{app}'))) = 1;
end;

{ What was left alone or went wrong with data from before, at the end. }
procedure TellAboutData;
var
  Data: String;
begin
  if not InProgramFiles then
    MsgBox('Blueteeth is installed in ' + ExpandConstant('{app}') + ', outside Program Files. If other people use ' +
      'this PC, they may be able to change its programs there, which run with full rights. To move it, uninstall ' +
      'Blueteeth and run this setup again; settings and pairings are kept.', mbInformation, MB_OK);
  Data := ExpandConstant('{commonappdata}\Blueteeth');
  if DataAside then
    MsgBox('There was a folder ' + Data + ' that wasn''t made by an administrator, so its settings and ' +
      'pairings weren''t used. It is beside the new one, with ".untrusted-" in its name.', mbInformation, MB_OK);
  if DataFailed then
    MsgBox('The folder ' + Data + ' couldn''t be made safe from other users of this PC, or this PC''s role ' +
      'couldn''t be saved in it. A program may be using the folder: restart the PC and run this setup again.',
      mbError, MB_OK);
  if ServiceFailed then
    MsgBox('The Blueteeth service couldn''t be registered or started, so Blueteeth doesn''t run yet. Restart the ' +
      'PC and run this setup again.', mbError, MB_OK);
  if RegKeyExists(HKEY_CURRENT_USER, '{#UninstallKey}') then
    MsgBox('An older Blueteeth, installed for your account only, is still here. Remove it in Settings > ' +
      'Apps > Installed apps.', mbInformation, MB_OK);
end;

procedure CurPageChanged(CurPageID: Integer);
var
  Why: String;
begin
  if (CurPageID = wpFinished) and not WizardSilent then
    TellAboutData;
  if CurPageID = wpSelectTasks then
    SetTrayTask;
  if CurPageID = UsbipMissingPage.ID then
  begin
    case UsbipResult of
      UsbipDeclined: Why := 'The administrator approval for its setup was declined.';
      UsbipFailed: Why := 'Its setup didn''t finish (code ' + IntToStr(UsbipResultCode) + '); its log is ' +
        ExpandConstant('{app}\usbip-win2-setup.log') + '.';
    else
      Why := 'usbip-win2 wasn''t found on this PC.';
    end;
    UsbipMissingPage.MsgLabel.Caption := Why + #13#10#13#10 +
      'Blueteeth is installed and runs without it, but devices only appear in Windows once ' +
      'usbip-win2 is installed. Its installer needs administrator rights; get it from:' + #13#10#13#10 +
      '{#UsbipReleases}' + #13#10#13#10 +
      'You can open that page at the end of this setup, or run this setup again.';
  end;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := (PageID = UsbipMissingPage.ID) and UsbipPresent;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  SetTrayTask;  { a silent setup shows no pages }
  ServiceWasStopped := ServiceIsStopped;
  ServiceTakenDown := ServiceExists and not ServiceWasStopped;
  StopBlueteeth;
  Result := '';
end;

#ifdef UsbipSetup
{ Runs usbip-win2's bundled setup elevated, quietly, and judges it by what
  is installed afterwards. Declining or a failure leaves Blueteeth installed
  and shows the "isn't installed" page. }
procedure RunUsbipSetup;
var
  Setup, Version: String;
  Launched: Boolean;
begin
  WizardForm.StatusLabel.Caption := 'Installing usbip-win2 {#UsbipVersion} (approve the administrator prompt)...';
  WizardForm.FilenameLabel.Caption := '';
  ExtractTemporaryFile('usbip-win2-setup.exe');
  Setup := ExpandConstant('{tmp}\usbip-win2-setup.exe');
  if not UsbipHashMatches(Setup, '{#UsbipSha256}') then
  begin
    Log('usbip-win2: the extracted setup doesn''t have the expected SHA-256; not running it');
    UsbipResult := UsbipFailed;
    UsbipResultCode := -1;
    Exit;
  end;
  UsbipResultCode := 0;
  Launched := ShellExec('runas', Setup, UsbipSetupParams(ExpandConstant('{app}\usbip-win2-setup.log')),
    '', SW_SHOWNORMAL, ewWaitUntilTerminated, UsbipResultCode);
  UsbipResult := UsbipOutcome(Launched, UsbipResultCode, UsbipFind(Version), Version, '{#UsbipVersion}');
  Log(Format('usbip-win2: launched=%d code=%d found version "%s" result=%d', [
    Ord(Launched), UsbipResultCode, Version, UsbipResult]));
  { Its setup always asks for a restart (AlwaysRestart=yes); pass it on. }
  if UsbipResult = UsbipDone then
    UsbipNeedsRestart := True;
end;
#endif

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    FilesDone := True;
#ifdef UsbipSetup
  if (CurStep = ssPostInstall) and (WizardIsTaskSelected('usbip') or WizardIsTaskSelected('usbipupdate')) then
    RunUsbipSetup;
#endif
end;

{ Puts back what this setup stopped if it didn't get to its end. The tray
  only where somebody is there: a silent setup starts none. }
procedure DeinitializeSetup;
var
  Tray: String;
  Code: Integer;
begin
  if not ServiceTakenDown and not TrayTakenDown then
    Exit;
  Tray := ExpandConstant('{app}\blueteeth-tray.exe');
  if (TrayAside <> '') and FileExists(TrayAside) and not FileExists(Tray) then
    RenameFile(TrayAside, Tray);
  if ServiceTakenDown and ServiceIsStopped then
  begin
    Log('The service is stopped; starting it again');
    Exec(ExpandConstant('{sys}\net.exe'), 'start Blueteeth', '', SW_HIDE, ewWaitUntilTerminated, Code);
  end;
  if TrayTakenDown and not FilesDone and not WizardSilent and FileExists(Tray) then
    ExecAsOriginalUser(Tray, '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;

function NeedRestart: Boolean;
begin
  Result := UsbipNeedsRestart;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Text: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    StopBlueteeth;
    { Also when the tray's own menu turned start-up on after installing. }
    RegDeleteValue(HKEY_CURRENT_USER, '{#RunKey}', '{#RunValue}');
  end;
  if (CurUninstallStep = usPostUninstall) and not UninstallSilent then
  begin
    Text := 'Blueteeth is removed. Your settings, pairings and keys are kept in ' +
      ExpandConstant('{commonappdata}') + '\Blueteeth; delete that folder (as an ' +
      'administrator) to remove them too.';
    { usbip-win2 is left installed: other programs may use it. }
    if UsbipPresent then
      Text := Text + #13#10#13#10 + 'usbip-win2 is still installed; remove it from ' +
        'Settings > Apps > Installed apps if nothing else uses it.';
    MsgBox(Text, mbInformation, MB_OK);
  end;
end;
