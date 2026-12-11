; SPDX-License-Identifier: GPL-3.0-only
; The Windows installer: a per-user install (no administrator rights) of the bundle that CI and vm/build.sh
; make in build\vbash-windows-x64. Build it with
;   iscc /DVersion=0.1.0 /DSource=build\vbash-windows-x64 /DOutput=build packaging\windows\vbash.iss
; Paths given on the command line are relative to this script's folder unless absolute.

#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Source
  #define Source "..\..\build\vbash-windows-x64"
#endif
#ifndef Output
  #define Output "..\..\build"
#endif

[Setup]
; Never change the AppId: upgrades and the uninstaller find earlier installs by it.
AppId={{2B866C2A-08A9-48DB-9F9C-441A88B5C5F8}
AppName=vbash
AppVersion={#Version}
AppPublisher=vbash
AppPublisherURL=https://github.com/binpas/vbash
AppSupportURL=https://github.com/binpas/vbash/issues
DefaultDirName={autopf}\vbash
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile={#Source}\LICENSE
SetupIconFile=..\vbash.ico
UninstallDisplayIcon={app}\vbash.exe
OutputDir={#Output}
OutputBaseFilename=vbash-{#Version}-windows-x64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: association; Description: "Open .vbash patches with vbash"; GroupDescription: "File types:"

[InstallDelete]
; An upgrade replaces the plugins, the libraries beside vbash.exe and the licence texts, so none from an older version lingers.
Type: filesandordirs; Name: "{app}\lib"
Type: files; Name: "{app}\*.dll"
Type: filesandordirs; Name: "{app}\licenses"

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: recursesubdirs createallsubdirs ignoreversion

[Icons]
Name: "{autoprograms}\vbash"; Filename: "{app}\vbash.exe"
Name: "{autodesktop}\vbash"; Filename: "{app}\vbash.exe"; Tasks: desktopicon

[Registry]
; HKA is the current user's classes for a per-user install, the machine's for an administrator install.
Root: HKA; Subkey: "Software\Classes\.vbash"; ValueType: string; ValueName: ""; ValueData: "vbash.patch"; Flags: uninsdeletevalue; Tasks: association
Root: HKA; Subkey: "Software\Classes\vbash.patch"; ValueType: string; ValueName: ""; ValueData: "vbash patch"; Flags: uninsdeletekey; Tasks: association
Root: HKA; Subkey: "Software\Classes\vbash.patch\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\vbash.exe,0"; Tasks: association
Root: HKA; Subkey: "Software\Classes\vbash.patch\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\vbash.exe"" ""%1"""; Tasks: association

[Run]
Filename: "{app}\vbash.exe"; Description: "{cm:LaunchProgram,vbash}"; Flags: nowait postinstall skipifsilent
; An update vbash started (setup /SILENT /RELAUNCH=1, see crates/app/src/update.rs) starts the new vbash, which reopens
; the last saved patch.
Filename: "{app}\vbash.exe"; Flags: nowait runasoriginaluser; Check: Relaunching

[Code]
function Relaunching: Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;
