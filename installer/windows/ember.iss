; Inno Setup script for Ember's Windows installer (ember-windows-x64-setup.exe).
; The release workflow compiles it with Inno Setup 6:
;
;   ISCC.exe /DAppVersion=0.1.0 /DSourceDir=<folder with ember.exe>
;            /DIconFile=<ember.ico> /DOutputDir=<folder> ember.iss
;
; It installs for the current user by default (no admin rights), into
; %LOCALAPPDATA%\Programs\Ember, and offers an all-users install instead. It
; adds a Start menu entry, Ember under "Open with" and Settings > Default apps
; for video and audio files, `ember` on PATH, and an uninstall entry.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\ember"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

[Setup]
; Never change AppId: Windows uses it to find an installed Ember to upgrade.
AppId={{CAB23E80-E27F-4BBA-A717-12FDA49E9636}
AppName=Ember
AppVersion={#AppVersion}
AppVerName=Ember {#AppVersion}
AppPublisher=vyeos
AppPublisherURL=https://github.com/vyeos/ember
AppSupportURL=https://github.com/vyeos/ember/issues
AppUpdatesURL=https://github.com/vyeos/ember/releases
DefaultDirName={autopf}\Ember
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
OutputBaseFilename=ember-windows-x64-setup
#ifdef IconFile
SetupIconFile={#IconFile}
#endif
UninstallDisplayIcon={app}\ember.exe
UninstallDisplayName=Ember
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes

[Tasks]
Name: desktopicon; Description: "Create a &desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\ember.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Ember"; Filename: "{app}\ember.exe"
Name: "{autodesktop}\Ember"; Filename: "{app}\ember.exe"; Tasks: desktopicon

[Registry]
; One file type for everything Ember opens.
Root: HKA; Subkey: "Software\Classes\Ember.Media"; ValueType: string; ValueData: "Media file"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Ember.Media\DefaultIcon"; ValueType: string; ValueData: """{app}\ember.exe"",0"
Root: HKA; Subkey: "Software\Classes\Ember.Media\shell\open\command"; ValueType: string; ValueData: """{app}\ember.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Ember"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\shell\open\command"; ValueType: string; ValueData: """{app}\ember.exe"" ""%1"""

; Settings > Default apps.
Root: HKA; Subkey: "Software\Ember"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Ember\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Ember"
Root: HKA; Subkey: "Software\Ember\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "A minimal, fast video player"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Ember"; ValueData: "Software\Ember\Capabilities"; Flags: uninsdeletevalue

; "Open with" for each extension.
Root: HKA; Subkey: "Software\Classes\.mp4\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".mp4"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mp4"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.m4v\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".m4v"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4v"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.mkv\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".mkv"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mkv"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.mov\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".mov"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mov"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.webm\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".webm"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".webm"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.avi\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".avi"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".avi"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.wmv\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".wmv"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wmv"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.mpg\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".mpg"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpg"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.mpeg\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".mpeg"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpeg"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.ts\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".ts"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ts"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.3gp\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".3gp"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".3gp"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.mp3\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".mp3"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mp3"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.m4a\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".m4a"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4a"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.flac\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".flac"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".flac"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.wav\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".wav"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wav"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.ogg\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".ogg"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ogg"; ValueData: "Ember.Media"
Root: HKA; Subkey: "Software\Classes\.opus\OpenWithProgids"; ValueType: string; ValueName: "Ember.Media"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\Applications\ember.exe\SupportedTypes"; ValueType: string; ValueName: ".opus"; ValueData: ""
Root: HKA; Subkey: "Software\Ember\Capabilities\FileAssociations"; ValueType: string; ValueName: ".opus"; ValueData: "Ember.Media"

; Win+R "ember".
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\ember.exe"; ValueType: string; ValueData: "{app}\ember.exe"; Flags: uninsdeletekey

; `ember` and `ember clip.mp4` in any new terminal.
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Check: not IsAdminInstallMode and NeedsAddPath(ExpandConstant('{app}'))
Root: HKLM; Subkey: "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Check: IsAdminInstallMode and NeedsAddPath(ExpandConstant('{app}'))

[Run]
Filename: "{app}\ember.exe"; Description: "Open Ember"; Flags: nowait postinstall skipifsilent

[Code]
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
