; Makes Kasi-Setup.exe. Installs for the current user only, so no administrator rights are needed.
#define Version "0.5.0"
[Setup]
AppId={{7C1B1F0E-6E0B-4B0E-9C55-0C6B5A51CA51}
AppName=Kasi
AppVersion={#Version}
AppPublisher=Shalom Mumo
AppPublisherURL=https://github.com/Shamu620/kasi
DefaultDirName={autopf}\Kasi
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\Kasi.exe
UninstallDisplayName=Kasi
OutputDir=..\dist
OutputBaseFilename=Kasi-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
ChangesAssociations=yes

[Tasks]
Name: "desktopicon"; Description: "Put a Kasi icon on the desktop"; Flags: unchecked

[InstallDelete]
Type: filesandordirs; Name: "{app}\clangd"

[Files]
Source: "..\dist\Kasi\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
; This is what makes Kasi appear in Start and in Windows search.
Name: "{autoprograms}\Kasi"; Filename: "{app}\Kasi.exe"; Comment: "C and C++ editor"
Name: "{autodesktop}\Kasi"; Filename: "{app}\Kasi.exe"; Tasks: desktopicon

[Registry]
; Offer Kasi under "Open with" for C, C++ and text files, without taking them over.
Root: HKA; Subkey: "Software\Classes\Applications\Kasi.exe"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\Kasi.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Kasi"
Root: HKA; Subkey: "Software\Classes\Applications\Kasi.exe\shell\open\command"; ValueType: string; ValueData: """{app}\Kasi.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\Applications\Kasi.exe\SupportedTypes"; ValueType: string; ValueName: ".c"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\Kasi.exe\SupportedTypes"; ValueType: string; ValueName: ".cpp"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\Kasi.exe\SupportedTypes"; ValueType: string; ValueName: ".txt"; ValueData: ""

[Run]
Filename: "{app}\Kasi.exe"; Description: "Open Kasi"; Flags: nowait postinstall skipifsilent
