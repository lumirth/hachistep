; Per-user installer: no administrator prompt, installed under
; %LOCALAPPDATA%\Programs, file types in HKCU. package.py passes Version,
; Binary, Icon, OutputDir and OutputBaseFilename.

[Setup]
; Keep AppId: Windows matches upgrades and the uninstaller by it.
AppId={{7F645408-AF41-4755-B81F-62AB045835BE}
AppName=hachistep
AppVersion={#Version}
AppPublisher=hachistep contributors
AppPublisherURL=https://github.com/lumirth/hachistep
DefaultDirName={autopf}\hachistep
DisableProgramGroupPage=yes
DisableDirPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesAssociations=yes
SetupIconFile={#Icon}
UninstallDisplayIcon={app}\hachistep.exe
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: associate; Description: "Open .hachi and .pwstate files with hachistep"
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#Binary}"; DestDir: "{app}"; DestName: "hachistep.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\hachistep"; Filename: "{app}\hachistep.exe"
Name: "{autodesktop}\hachistep"; Filename: "{app}\hachistep.exe"; Tasks: desktopicon

; The same keys Settings → General writes, so the switch there shows them.
[Registry]
Root: HKA; Subkey: "Software\Classes\.hachi"; ValueType: string; ValueData: "hachistep.hachi"; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\Classes\hachistep.hachi"; ValueType: string; ValueData: "hachistep file"; Flags: uninsdeletekey; Tasks: associate
Root: HKA; Subkey: "Software\Classes\hachistep.hachi\DefaultIcon"; ValueType: string; ValueData: """{app}\hachistep.exe"",0"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\hachistep.hachi\shell\open\command"; ValueType: string; ValueData: """{app}\hachistep.exe"" ""%1"""; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.pwstate"; ValueType: string; ValueData: "hachistep.pwstate"; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\Classes\hachistep.pwstate"; ValueType: string; ValueData: "Pokéwalker save state"; Flags: uninsdeletekey; Tasks: associate
Root: HKA; Subkey: "Software\Classes\hachistep.pwstate\DefaultIcon"; ValueType: string; ValueData: """{app}\hachistep.exe"",0"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\hachistep.pwstate\shell\open\command"; ValueType: string; ValueData: """{app}\hachistep.exe"" ""%1"""; Tasks: associate

[Run]
Filename: "{app}\hachistep.exe"; Description: "Open hachistep"; Flags: nowait postinstall skipifsilent
