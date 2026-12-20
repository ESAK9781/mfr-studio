; Inno Setup 6 script for MFR Studio (Windows x64)
; Build with: ISCC.exe /DMyAppVersion=0.1.1 packaging\windows\mfr-studio.iss

#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

#define MyAppName "MFR Studio"
#define MyAppPublisher "MFR Studio"
#define MyAppURL "https://esak9781.github.io/mfr-studio/about"
#define MyAppExeName "MFR Studio.exe"

[Setup]
AppId={{B7E4A6C1-4F29-4C8B-9D31-8E6F5A1C2B04}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL=https://github.com/ESAK9781/mfr-studio/issues
AppUpdatesURL=https://github.com/ESAK9781/mfr-studio/releases
; Per-user install so no UAC admin prompt is needed and the in-app self-updater can replace files.
PrivilegesRequired=lowest
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
LicenseFile=..\..\LICENSE-MIT
OutputDir=..\..\dist
OutputBaseFilename=MFR-Studio-windows-x64-setup
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
UninstallDisplayIcon={app}\{#MyAppExeName}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\..\pkg\MFR Studio\MFR Studio.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\pkg\MFR Studio\mfr-mcp.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\.mfr"; ValueType: string; ValueName: ""; ValueData: "MFRStudio.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\MFRStudio.Document"; ValueType: string; ValueName: ""; ValueData: "MFR Studio Memorandum"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\MFRStudio.Document\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName},0"
Root: HKA; Subkey: "Software\Classes\MFRStudio.Document\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
