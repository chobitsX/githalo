; Compile using installer.ps1 so the payload and its version come from the same ZIP.
#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef PayloadDir
  #error PayloadDir is required
#endif

[Setup]
AppId={{B57E7979-CFA7-41D5-A28F-1838716C41E1}
AppName=GitHalo
AppVersion={#AppVersion}
VersionInfoVersion={#AppVersion}.0
VersionInfoTextVersion={#AppVersion}
VersionInfoProductName=GitHalo
VersionInfoProductVersion={#AppVersion}.0
VersionInfoProductTextVersion={#AppVersion}
AppPublisher=GitHalo Contributors
AppPublisherURL=https://github.com/chobitsX/githalo
AppSupportURL=https://github.com/chobitsX/githalo/issues
AppUpdatesURL=https://github.com/chobitsX/githalo/releases
DefaultDirName={localappdata}\Programs\GitHalo
DefaultGroupName=GitHalo
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
MinVersion=10.0
#if AppArchitecture == "x86_64"
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#else
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#endif
OutputBaseFilename=GitHalo-{#AppVersion}-windows-{#AppArchitecture}-setup
SetupIconFile=githalo.ico
UninstallDisplayIcon={app}\GitHalo.exe
LicenseFile={#PayloadDir}\LICENSE
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
DisableDirPage=no
CloseApplications=yes
CloseApplicationsFilter=GitHalo.exe,*.dll
RestartApplications=no
SetupLogging=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#PayloadDir}\GitHalo.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\*.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#PayloadDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\NOTICE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\GitHalo"; Filename: "{app}\GitHalo.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\GitHalo"; Filename: "{app}\GitHalo.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\GitHalo.exe"; Description: "{cm:LaunchProgram,GitHalo}"; Flags: nowait postinstall skipifsilent

; User databases, preferences, repositories and update caches are outside {app}.
; Do not add an [UninstallDelete] rule for those locations.
