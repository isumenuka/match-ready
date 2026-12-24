; Builds MatchReady-Setup.exe with Inno Setup 6.7:
;   cargo build --release
;   iscc /DVersion=1.1.0 installer\match-ready.iss
;
; It installs for the current user only, so it never asks for administrator rights.

#ifndef Version
  #error Give the version, for example /DVersion=1.1.0
#endif

[Setup]
AppId={{6E0B0A57-3C0B-4E1C-9A55-2D7C5B0E8F41}
AppName=Match Ready
AppVersion={#Version}
AppVerName=Match Ready {#Version}
AppPublisher=isumenuka
AppPublisherURL=https://github.com/isumenuka/match-ready
AppSupportURL=https://github.com/isumenuka/match-ready/issues
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DefaultDirName={localappdata}\Programs\Match Ready
DisableDirPage=yes
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
InfoBeforeFile=before-install.txt
; The window of the app holds this. Setup and uninstall ask to close the app first.
AppMutex=Local\MatchReady
SetupMutex=Local\MatchReadySetup
CloseApplications=no
OutputDir=..\target\installer
OutputBaseFilename=MatchReady-Setup
SetupIconFile=..\assets\match-ready.ico
UninstallDisplayIcon={app}\match-ready.ico
UninstallDisplayName=Match Ready
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
VersionInfoVersion={#Version}

[Tasks]
Name: desktopicon; Description: "Put a shortcut on the desktop"

[Files]
Source: "..\target\release\match-ready.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\match-ready.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Match Ready"; Filename: "{app}\match-ready.exe"; IconFilename: "{app}\match-ready.ico"
Name: "{autodesktop}\Match Ready"; Filename: "{app}\match-ready.exe"; IconFilename: "{app}\match-ready.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\match-ready.exe"; Description: "Open Match Ready"; Flags: nowait postinstall skipifsilent

[Code]
const
  Done = 0;
  GameIsOpen = 2;

var
  KeepSavedGraphics: Boolean;

function OwnFolder: String;
begin
  Result := ExpandConstant('{localappdata}\MatchReady');
end;

{ Version 1.0 could set the graphics to low and lock VALORANT's settings file. Asks the app
  to undo that, if it is still so. See prepare_uninstall in main.rs. }
function BringGraphicsBack: Integer;
begin
  if not FileExists(ExpandConstant('{app}\match-ready.exe')) then
    Result := 1
  else if not Exec(ExpandConstant('{app}\match-ready.exe'), '--prepare-uninstall', '',
    SW_HIDE, ewWaitUntilTerminated, Result) then
    Result := 1;
end;

{ Nothing has been removed yet when this runs, so Abort leaves the app as it was. }
procedure RestoreGraphicsOrStop;
var
  Code: Integer;
begin
  while True do
  begin
    Code := BringGraphicsBack;
    if Code = Done then
      Exit;
    Log('Bringing the graphics back returned ' + IntToStr(Code));
    if Code = GameIsOpen then
    begin
      if SuppressibleTaskDialogMsgBox('VALORANT is open',
        'Match Ready has to unlock VALORANT''s settings file before it is removed. ' +
        'Close VALORANT, then try again.', mbError,
        MB_RETRYCANCEL, ['Try again', 'Stop'], 0, IDCANCEL) <> IDRETRY then
        Abort;
    end
    else
      case SuppressibleTaskDialogMsgBox('Your old graphics settings could not be brought back',
        'If you continue, VALORANT''s settings file may stay locked. Your old settings are ' +
        'then kept in this folder:' + #13#10 + OwnFolder, mbError,
        MB_YESNOCANCEL, ['Try again', 'Continue without them', 'Stop'], 0, IDCANCEL) of
        IDYES: ;
        IDNO:
          begin
            KeepSavedGraphics := True;
            Exit;
          end;
      else
        Abort;
      end;
  end;
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then
    RestoreGraphicsOrStop
  else if Step = usPostUninstall then
  begin
    if KeepSavedGraphics then
    begin
      DeleteFile(OwnFolder + '\config.json');
      DeleteFile(OwnFolder + '\history.csv');
      DeleteFile(OwnFolder + '\waiting.csv');
    end
    else
      DelTree(OwnFolder, True, True, True);
  end;
end;
