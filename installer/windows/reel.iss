; Inno Setup script for Reel's Windows installer (reel-windows-x64-setup.exe).
; The release workflow compiles it with Inno Setup 6:
;
;   ISCC.exe /DAppVersion=0.1.0 /DSourceDir=<folder with reel.exe, JetBrainsMono-LICENSE>
;            /DIconFile=<reel.ico> /DOutputDir=<folder> reel.iss
;
; It installs for the current user by default (no admin rights), into
; %LOCALAPPDATA%\Programs\Reel, and offers an all-users install instead. It
; adds a Start menu entry, Reel under "Open with" and Settings > Default apps
; for video and audio files, `reel` on PATH, and an uninstall entry.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\reel"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

[Setup]
; Never change AppId: Windows uses it to find an installed Reel to upgrade.
AppId={{CAB23E80-E27F-4BBA-A717-12FDA49E9636}
AppName=Reel
AppVersion={#AppVersion}
AppVerName=Reel {#AppVersion}
AppPublisher=vyeos
AppPublisherURL=https://github.com/vyeos/reel
AppSupportURL=https://github.com/vyeos/reel/issues
AppUpdatesURL=https://github.com/vyeos/reel/releases
DefaultDirName={autopf}\Reel
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesAssociations=yes
ChangesEnvironment=yes
CloseApplications=yes
RestartApplications=no
OutputDir={#OutputDir}
OutputBaseFilename=reel-windows-x64-setup
#ifdef IconFile
SetupIconFile={#IconFile}
#endif
UninstallDisplayIcon={app}\reel.exe
UninstallDisplayName=Reel
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes

[Tasks]
Name: desktopicon; Description: "Create a &desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\reel.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\JetBrainsMono-LICENSE"; DestDir: "{app}"; Flags: ignoreversion

; Reel was called Ember before 0.2.0. The same AppId makes this an upgrade of
; an Ember install, in its folder; clear what only the old name used.
[InstallDelete]
Type: files; Name: "{app}\ember.exe"
Type: files; Name: "{autoprograms}\Ember.lnk"
Type: files; Name: "{autodesktop}\Ember.lnk"

[Icons]
Name: "{autoprograms}\Reel"; Filename: "{app}\reel.exe"
Name: "{autodesktop}\Reel"; Filename: "{app}\reel.exe"; Tasks: desktopicon

[Registry]
; Keys from the old name, Ember (see [InstallDelete]).
Root: HKA; Subkey: "Software\Classes\Ember.Media"; ValueType: none; Flags: deletekey
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe"; ValueType: none; Flags: deletekey
Root: HKA; Subkey: "Software\Ember"; ValueType: none; Flags: deletekey
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: none; ValueName: "Ember"; Flags: deletevalue
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\ember.exe"; ValueType: none; Flags: deletekey

; One file type for everything Reel opens.
Root: HKA; Subkey: "Software\Classes\Reel.Media"; ValueType: string; ValueData: "Media file"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Reel.Media\DefaultIcon"; ValueType: string; ValueData: """{app}\reel.exe"",0"
Root: HKA; Subkey: "Software\Classes\Reel.Media\shell\open\command"; ValueType: string; ValueData: """{app}\reel.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Reel"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\shell\open\command"; ValueType: string; ValueData: """{app}\reel.exe"" ""%1"""

; Settings > Default apps.
Root: HKA; Subkey: "Software\Reel"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Reel\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Reel"
Root: HKA; Subkey: "Software\Reel\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "A minimal, fast video player"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Reel"; ValueData: "Software\Reel\Capabilities"; Flags: uninsdeletevalue

; "Open with" for each extension.
Root: HKA; Subkey: "Software\Classes\.mp4\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".mp4"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mp4"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.m4v\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".m4v"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4v"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.mkv\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".mkv"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mkv"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.mov\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".mov"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mov"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.webm\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".webm"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".webm"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.avi\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".avi"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".avi"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.wmv\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".wmv"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wmv"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.mpg\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".mpg"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpg"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.mpeg\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".mpeg"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpeg"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.ts\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".ts"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ts"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.3gp\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".3gp"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".3gp"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.mp3\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".mp3"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mp3"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.m4a\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".m4a"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4a"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.flac\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".flac"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".flac"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.wav\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".wav"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wav"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.ogg\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".ogg"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ogg"; ValueData: "Reel.Media"
Root: HKA; Subkey: "Software\Classes\.opus\OpenWithProgids"; ValueType: string; ValueName: "Reel.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\reel.exe\SupportedTypes"; ValueType: string; ValueName: ".opus"; ValueData: ""
Root: HKA; Subkey: "Software\Reel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".opus"; ValueData: "Reel.Media"

; Win+R "reel".
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\reel.exe"; ValueType: string; ValueData: "{app}\reel.exe"; Flags: uninsdeletekey

; `reel` and `reel clip.mp4` in any new terminal.
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Check: not IsAdminInstallMode and NeedsAddPath(ExpandConstant('{app}'))
Root: HKLM; Subkey: "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Check: IsAdminInstallMode and NeedsAddPath(ExpandConstant('{app}'))

[Run]
Filename: "{app}\reel.exe"; Description: "Open Reel"; Flags: nowait postinstall skipifsilent
; After an update the app started (silently, with /RELAUNCH=1), start the new version.
Filename: "{app}\reel.exe"; Flags: nowait runasoriginaluser; Check: ShouldRelaunch

[Code]
// The app passes /RELAUNCH=1 when it installs an update (src/family/update.rs).
function ShouldRelaunch: Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;

function PathKey(var Root: Integer): String;
begin
  if IsAdminInstallMode then begin
    Root := HKEY_LOCAL_MACHINE;
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  end else begin
    Root := HKEY_CURRENT_USER;
    Result := 'Environment';
  end;
end;

function NeedsAddPath(Dir: String): Boolean;
var
  Root: Integer;
  Key, Path: String;
begin
  Key := PathKey(Root);
  if not RegQueryStringValue(Root, Key, 'Path', Path) then begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';') = 0;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Root: Integer;
  Key, Path, Dir: String;
  P: Integer;
begin
  if CurUninstallStep <> usPostUninstall then exit;
  Key := PathKey(Root);
  if not RegQueryStringValue(Root, Key, 'Path', Path) then exit;
  Dir := ExpandConstant('{app}');
  Path := ';' + Path + ';';
  P := Pos(';' + Uppercase(Dir) + ';', Uppercase(Path));
  if P = 0 then exit;
  Delete(Path, P, Length(Dir) + 1);
  Path := Copy(Path, 2, Length(Path) - 2);
  RegWriteExpandStringValue(Root, Key, 'Path', Path);
end;
