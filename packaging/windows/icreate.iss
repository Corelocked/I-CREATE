; The Windows installer. packaging/windows/build.ps1 runs this with Inno Setup 6.
#ifndef Version
  #error Pass /DVersion=x.y.z
#endif
#define Root "..\.."

[Setup]
AppId={{7B0C2C0E-6C0B-4F0B-9B1E-2B6A3D1C5E41}
AppName=iCreate
AppVersion={#Version}
AppVerName=iCreate {#Version}
AppPublisher=Corelocked
AppPublisherURL=https://github.com/Corelocked/I-CREATE
AppSupportURL=https://github.com/Corelocked/I-CREATE/issues
AppUpdatesURL=https://github.com/Corelocked/I-CREATE/releases
VersionInfoVersion={#Version}
DefaultDirName={autopf}\iCreate
DisableProgramGroupPage=yes
; Nobody needs to be an administrator. Those who are can install it for everyone.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
WizardStyle=modern
SetupIconFile={#Root}\packaging\icon.ico
UninstallDisplayIcon={app}\icreate.exe
UninstallDisplayName=iCreate
ChangesAssociations=yes
CloseApplications=yes
RestartApplications=no
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Root}\target\dist
OutputBaseFilename=iCreate-{#Version}-windows-x64-setup

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: associate; Description: "Open .icreate artwork with iCreate"

[Files]
Source: "{#Root}\target\release\icreate.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\crates\text-engine\fonts\*-OFL.txt"; DestDir: "{app}\font-licenses"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\iCreate"; Filename: "{app}\icreate.exe"
Name: "{autodesktop}\iCreate"; Filename: "{app}\icreate.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\.icreate"; ValueType: string; ValueData: "iCreate.Artwork"; Flags: uninsdeletevalue uninsdeletekeyifempty; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.icreate\OpenWithProgids"; ValueType: string; ValueName: "iCreate.Artwork"; Flags: uninsdeletevalue uninsdeletekeyifempty; Tasks: associate
Root: HKA; Subkey: "Software\Classes\iCreate.Artwork"; ValueType: string; ValueData: "iCreate artwork"; Flags: uninsdeletekey; Tasks: associate
Root: HKA; Subkey: "Software\Classes\iCreate.Artwork\DefaultIcon"; ValueType: string; ValueData: "{app}\icreate.exe,0"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\iCreate.Artwork\shell\open\command"; ValueType: string; ValueData: """{app}\icreate.exe"" ""%1"""; Tasks: associate

[Run]
Filename: "{app}\icreate.exe"; Description: "{cm:LaunchProgram,iCreate}"; Flags: nowait postinstall skipifsilent

; Artwork and brushes in %LOCALAPPDATA%\I-CREATE belong to the user. Uninstalling leaves them.
