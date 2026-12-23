#ifndef AppVersion
; AppVersion 必须是纯数字点分格式（Inno 的 AppVersion/VersionInfoVersion 要求）；
; beta 预发布标识在 DisplayVersion 中体现。
#define AppVersion "0.2.0"
#endif
#ifndef DisplayVersion
; 完整显示版本，可含 SemVer 预发布标识（如 0.2.0-beta.1）；由 build-installer.ps1 传入。
#define DisplayVersion "0.2.0"
#endif
#ifndef BuildDir
#define BuildDir "target\x86_64-pc-windows-msvc\release"
#endif

#define AppName "Flux Launcher CN"
#define AppPublisher "lvxingqi"
#define AppExeName "flux-launcher.exe"
#define AppDescription "A lightweight native Windows 11 launcher and file search tool"
#define AppUrl "https://github.com/lvxingqi/flux-launcher-cn"

[Setup]
AppId={{03BBAE09-3528-4CD6-A941-5553ABD33A6C}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#DisplayVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppUrl}
AppSupportURL={#AppUrl}/issues
AppUpdatesURL={#AppUrl}/releases/latest
AppCopyright=Copyright (C) 2026 m1nuzz; Copyright (C) 2026 lvxingqi
DefaultDirName={localappdata}\Programs\Flux Launcher CN
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=commandline
CloseApplications=yes
RestartApplications=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64
OutputBaseFilename=FluxLauncherCN-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile=flux-launcher.ico
UninstallDisplayIcon={app}\flux-launcher.ico
VersionInfoVersion={#AppVersion}
VersionInfoDescription={#AppDescription}
VersionInfoProductName={#AppName}
VersionInfoCompany={#AppPublisher}
LicenseFile=..\..\LICENSE
OutputDir=..\..\artifacts\installer
LanguageDetectionMethod=uilanguage

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "languages\ChineseSimplified.isl"

[CustomMessages]
english.StartupTask=Start Flux Launcher CN automatically with Windows
english.StartupTaskGroup=Windows startup:
english.LaunchNow=Launch Flux Launcher CN now
chinesesimplified.StartupTask=随 Windows 自动启动 Flux Launcher CN
chinesesimplified.StartupTaskGroup=Windows 启动：
chinesesimplified.LaunchNow=立即启动 Flux Launcher CN
english.SameVersionInstalled=Flux Launcher CN version %1 is already installed. Uninstall it before running this installer again.
chinesesimplified.SameVersionInstalled=Flux Launcher CN %1 版本已安装。请先卸载现有版本，再运行此安装程序。

[Tasks]
Name: "startup"; Description: "{cm:StartupTask}"; GroupDescription: "{cm:StartupTaskGroup}"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "flux-launcher.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\{#AppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\THIRD-PARTY-NOTICES.md"; DestDir: "{app}"; DestName: "THIRD-PARTY-NOTICES.md"; Flags: ignoreversion
Source: "..\..\vendor\windui\LICENSE-MIT"; DestDir: "{app}\licenses\windui"; DestName: "LICENSE-MIT"; Flags: ignoreversion
Source: "..\..\vendor\windui\LICENSE-APACHE"; DestDir: "{app}\licenses\windui"; DestName: "LICENSE-APACHE"; Flags: ignoreversion
Source: "languages\LICENSE-ChineseSimplified-MIT.txt"; DestDir: "{app}\licenses\installer-language"; DestName: "LICENSE-ChineseSimplified-MIT.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\Flux Launcher CN"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\flux-launcher.ico"; IconIndex: 0
Name: "{autodesktop}\Flux Launcher CN"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\flux-launcher.ico"; IconIndex: 0; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Flux Launcher CN"; ValueData: "{code:StartupCommand}"; Flags: uninsdeletevalue; Tasks: startup

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchNow}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#AppExeName}"; Parameters: "--shutdown"; Flags: waituntilterminated skipifdoesntexist; RunOnceId: "FluxLauncherShutdown"

[UninstallDelete]
Type: filesandordirs; Name: "{app}"
Type: filesandordirs; Name: "{group}"
Type: filesandordirs; Name: "{userappdata}\FluxLauncherCN"
Type: filesandordirs; Name: "{userappdata}\FluxLauncher"

[Code]
function StartupCommand(Param: String): String;
begin
  Result := '"' + ExpandConstant('{app}\{#AppExeName}') + '" --startup';
end;

function InitializeSetup(): Boolean;
begin
  Result := True;
end;

procedure InitializeWizard();
var
  InstalledVersion: String;
  UninstallKey: String;
begin
  UninstallKey := 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{03BBAE09-3528-4CD6-A941-5553ABD33A6C}_is1';
  if not WizardSilent and
     RegQueryStringValue(HKEY_AUTO, UninstallKey, 'DisplayVersion', InstalledVersion) and
     (InstalledVersion = '{#AppVersion}') then
  begin
    MsgBox(FmtMessage(CustomMessage('SameVersionInstalled'), ['{#AppVersion}']), mbError, MB_OK);
    Abort;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  InstalledVersion: String;
  UninstallKey: String;
begin
  Result := '';
  if WizardSilent then
  begin
    UninstallKey := 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{03BBAE09-3528-4CD6-A941-5553ABD33A6C}_is1';
    if RegQueryStringValue(HKEY_AUTO, UninstallKey, 'DisplayVersion', InstalledVersion) and
       (InstalledVersion = '{#AppVersion}') then
      Result := FmtMessage(CustomMessage('SameVersionInstalled'), ['{#AppVersion}']);
  end;
end;
