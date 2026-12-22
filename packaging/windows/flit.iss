[Setup]
AppId=brano-san.Flit
AppName=Flit
AppVersion={#FlitVersion}
AppPublisher=brano-san
AppPublisherURL=https://github.com/brano-san/Flit
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DefaultDirName={localappdata}\Programs\Flit
DisableProgramGroupPage=yes
DisableDirPage=no
UninstallDisplayIcon={app}\flit.exe
SetupIconFile=..\..\assets\icon\flit.ico
OutputDir=..\..\target\packages
OutputBaseFilename=flit-{#FlitVersion}-x86_64-windows-setup
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "uk"; MessagesFile: "compiler:Languages\Ukrainian.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\..\target\dist\flit.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\dist\flit-indexd.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\THIRD-PARTY.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\packaging\licenses\UnRAR.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Flit"; Filename: "{app}\flit.exe"
Name: "{userdesktop}\Flit"; Filename: "{app}\flit.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\flit.exe"; Description: "{cm:LaunchProgram,Flit}"; Flags: postinstall nowait skipifsilent unchecked

[UninstallRun]
Filename: "{app}\flit.exe"; Parameters: "--unregister"; Flags: runhidden waituntilterminated skipifdoesntexist; RunOnceId: "FlitUnregister"
