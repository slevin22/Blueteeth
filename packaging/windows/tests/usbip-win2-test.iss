; Unit tests for ..\usbip-win2.isi: version comparison, what to offer,
; usbip-win2's setup switches, how a run is judged, the hash check, and a
; ShellExec's exit code, and a report (not a check) of what detection finds on this PC.
;
; It is a setup whose InitializeSetup runs the tests and returns False, so
; it never shows a wizard and never installs anything. build-release.ps1
; builds and runs it:
;   ISCC /O<dir> usbip-win2-test.iss
;   <dir>\usbip-win2-logic-test.exe /VERYSILENT /SUPPRESSMSGBOXES /OUT=<results file>
; The results file ends with "passed: N, failed: M".

[Setup]
AppName=Blueteeth usbip-win2 logic test
AppVersion=0
PrivilegesRequired=lowest
CreateAppDir=no
Uninstallable=no
OutputBaseFilename=usbip-win2-logic-test

[Code]
#include "..\usbip-win2.isi"

var
  Report: String;
  Passed, Failed: Integer;

procedure Expect(Name: String; Ok: Boolean);
begin
  if Ok then
  begin
    Passed := Passed + 1;
    Report := Report + 'ok    ' + Name + #13#10;
  end
  else
  begin
    Failed := Failed + 1;
    Report := Report + 'FAIL  ' + Name + #13#10;
  end;
end;

procedure TestVersions;
begin
  Expect('same version', CompareVersions('0.9.8.1', '0.9.8.1') = 0);
  Expect('older last part', CompareVersions('0.9.8.0', '0.9.8.1') = -1);
  Expect('newer last part', CompareVersions('0.9.8.2', '0.9.8.1') = 1);
  Expect('numbers, not text (0.9.10 > 0.9.9)', CompareVersions('0.9.10', '0.9.9') = 1);
  Expect('missing parts are 0', CompareVersions('0.9.8', '0.9.8.0') = 0);
  Expect('shorter and older', CompareVersions('0.9.8', '0.9.8.1') = -1);
  Expect('major beats minor', CompareVersions('1.0', '0.99.99.99') = 1);
  Expect('spaces ignored', CompareVersions(' 0.9.8.1 ', '0.9.8.1') = 0);
  Expect('empty is oldest', CompareVersions('', '0.9.8.1') = -1);
  Expect('both empty', CompareVersions('', '') = 0);
end;

procedure TestState;
begin
  Expect('state: none installed', UsbipState(False, '', '0.9.8.1') = UsbipMissing);
  Expect('state: version is ignored when missing', UsbipState(False, '0.9.8.1', '0.9.8.1') = UsbipMissing);
  Expect('state: older offers an update', UsbipState(True, '0.9.7.5', '0.9.8.1') = UsbipOlder);
  Expect('state: the same', UsbipState(True, '0.9.8.1', '0.9.8.1') = UsbipCurrent);
  Expect('state: newer is left alone', UsbipState(True, '0.9.9.0', '0.9.8.1') = UsbipCurrent);
  Expect('state: unknown version is left alone', UsbipState(True, '', '0.9.8.1') = UsbipCurrent);
end;

procedure TestParams;
var
  P: String;
begin
  P := UsbipSetupParams('C:\x y\usbip.log');
  Expect('params: very silent', Pos('/VERYSILENT ', P) = 1);
  Expect('params: no message boxes', Pos(' /SUPPRESSMSGBOXES', P) > 0);
  Expect('params: no restart of its own', Pos(' /NORESTART', P) > 0);
  Expect('params: restart reported as 3010', Pos(' /RESTARTEXITCODE=3010', P) > 0);
  Expect('params: fixed components only', Pos(' /COMPONENTS="main,client"', P) > 0);
  Expect('params: VC++ runtime', Pos(' /TASKS="vcredist"', P) > 0);
  Expect('params: quoted log path', Pos(' /LOG="C:\x y\usbip.log"', P) > 0);
end;

procedure TestOutcome;
begin
  Expect('outcome: installed (exit 0)', UsbipOutcome(True, 0, True, '0.9.8.1', '0.9.8.1') = UsbipDone);
  Expect('outcome: installed (restart code)', UsbipOutcome(True, 3010, True, '0.9.8.1', '0.9.8.1') = UsbipDone);
  Expect('outcome: installed, version unknown', UsbipOutcome(True, 0, True, '', '0.9.8.1') = UsbipDone);
  Expect('outcome: UAC declined', UsbipOutcome(False, 1223, False, '', '0.9.8.1') = UsbipDeclined);
  Expect('outcome: could not start', UsbipOutcome(False, 2, False, '', '0.9.8.1') = UsbipFailed);
  Expect('outcome: setup failed (exit 1)', UsbipOutcome(True, 1, False, '', '0.9.8.1') = UsbipFailed);
  Expect('outcome: exit 0 but nothing there', UsbipOutcome(True, 0, False, '', '0.9.8.1') = UsbipFailed);
  Expect('outcome: update left the old version', UsbipOutcome(True, 0, True, '0.9.7.5', '0.9.8.1') = UsbipFailed);
  Expect('outcome: error exit even if present', UsbipOutcome(True, 5, True, '0.9.8.1', '0.9.8.1') = UsbipFailed);
end;

procedure TestHash;
var
  Path: String;
begin
  Path := ExpandConstant('{tmp}\hash-test.txt');
  SaveStringToFile(Path, 'abc', False);
  Expect('hash: matches (any case)', UsbipHashMatches(Path,
    'BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD'));
  Expect('hash: differs', not UsbipHashMatches(Path,
    'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ae'));
  Expect('hash: missing file', not UsbipHashMatches(Path + '.none', ''));
end;

{ blueteeth.iss judges usbip-win2's setup by the code ShellExec gives back
  when it waits: check that this is the program's exit code (run without
  elevation here; 'runas' only adds the prompt). }
procedure TestShellExecExitCode;
var
  Code: Integer;
  Ran: Boolean;
begin
  Code := -1;
  Ran := ShellExec('', ExpandConstant('{cmd}'), '/c exit 7', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Expect('ShellExec waits and returns the exit code', Ran and (Code = 7));
  Code := -1;
  Ran := ShellExec('', ExpandConstant('{tmp}\missing-program.exe'), '', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Expect('ShellExec reports a program it could not start', (not Ran) and (Code <> 0));
end;

function InitializeSetup(): Boolean;
var
  Version, Names: String;
  Present: Boolean;
begin
  TestVersions;
  TestState;
  TestParams;
  TestOutcome;
  TestHash;
  TestShellExecExitCode;
  Present := UsbipFind(Version);
  Names := 'missing';
  case UsbipState(Present, Version, '0.9.8.1') of
    UsbipOlder: Names := 'older than 0.9.8.1';
    UsbipCurrent: Names := 'current';
  end;
  if Present then
    Report := Report + 'this PC: usbip.exe found, version "' + Version + '" (' + Names + ')' + #13#10
  else
    Report := Report + 'this PC: usbip.exe not found (' + Names + ')' + #13#10;
  Report := Report + 'passed: ' + IntToStr(Passed) + ', failed: ' + IntToStr(Failed) + #13#10;
  SaveStringToFile(ExpandConstant('{param:OUT|usbip-win2-test.txt}'), Report, False);
  Result := False;
end;
