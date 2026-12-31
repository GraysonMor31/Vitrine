; Vitrine's installer, built with Inno Setup 6. After a release build:
;
;   ISCC /DAppVersion=1.0.0-beta3 installer\vitrine.iss
;
; The setup program lands in dist\. It installs for the signed-in user only, so
; it never asks for administrator rights.

#ifndef AppVersion
  #error Pass the version, for example /DAppVersion=1.0.0
#endif
; Windows' version details take numbers only, so a suffix such as -beta1 is left
; off those.
#define Numbers Copy(AppVersion, 1, Pos("-", AppVersion + "-") - 1)
#ifndef SourceExe
  #define SourceExe "..\target\x86_64-pc-windows-msvc\release\vitrine.exe"
#endif
#define Repository "https://github.com/GraysonMor31/Vitrine"

[Setup]
; Never change this: it is how an upgrade finds the copy it replaces.
AppId={{E0434E08-2046-49F3-B60F-9F04CCE4DD92}
AppName=Vitrine
AppVersion={#AppVersion}
AppVerName=Vitrine {#AppVersion}
AppPublisher=GraysonMor31
AppPublisherURL={#Repository}
AppSupportURL={#Repository}/issues
AppUpdatesURL={#Repository}/releases
VersionInfoVersion={#Numbers}
VersionInfoProductTextVersion={#AppVersion}
PrivilegesRequired=lowest
DefaultDirName={autopf}\Vitrine
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 11.
MinVersion=10.0.22000
; Vitrine is closed by PrepareToInstall below, and is not reopened behind the
; user's back.
RestartApplications=no
SetupIconFile=..\assets\vitrine.ico
UninstallDisplayIcon={app}\vitrine.exe
UninstallDisplayName=Vitrine
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
OutputDir=..\dist
OutputBaseFilename=Vitrine-Setup-{#AppVersion}

[Tasks]
Name: "startup"; Description: "Start Vitrine when I sign in"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "vitrine.exe"; Flags: ignoreversion

[InstallDelete]
; Made again below if wanted, so that unticking the box takes effect.
Type: files; Name: "{userstartup}\Vitrine.lnk"

[Icons]
Name: "{autoprograms}\Vitrine"; Filename: "{app}\vitrine.exe"
Name: "{userstartup}\Vitrine"; Filename: "{app}\vitrine.exe"; Tasks: startup

[Run]
Filename: "{app}\vitrine.exe"; Description: "Start Vitrine now"; Flags: nowait postinstall skipifsilent
; An update started from Vitrine's settings shows no pages, so it starts
; Vitrine again itself.
Filename: "{app}\vitrine.exe"; Flags: nowait; Check: Relaunch

[Code]
function Relaunch: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:relaunch|0}') = '1');
end;

{ Runs one of Vitrine's helper commands and waits for it to succeed. }
function Helper(const Exe, Argument: String): Boolean;
var
  Code: Integer;
begin
  Result := Exec(Exe, Argument, '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

{ Closes a running Vitrine, from whichever folder it was started. The new program
  does the asking, so this works whatever version is running. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  ExtractTemporaryFile('vitrine.exe');
  if not Helper(ExpandConstant('{tmp}\vitrine.exe'), '--quit') then
    Result := 'Vitrine is running and did not close. Quit it from its right-click menu, then try again.';
end;

{ Closes Vitrine and makes sure the Windows taskbar is back before its program
  goes. Settings, notes and to-dos in %APPDATA%\Vitrine are left alone. }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Exe: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    Exe := ExpandConstant('{app}\vitrine.exe');
    if not Helper(Exe, '--quit') then
      SuppressibleMsgBox('Vitrine did not close. Quit it, then delete what is left of its folder.',
        mbError, MB_OK, IDOK);
    Helper(Exe, '--restore');
  end;
end;
