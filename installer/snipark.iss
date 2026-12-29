; Snipark Windows x86_64 Installer Script (Inno Setup 6+)
; Produces dist\Snipark-<AppVersion>-x86_64-Setup.exe

#ifndef AppVersion
  #define AppVersion "0.1.12"
#endif

[Setup]
AppId={{8E9D4F21-7C4B-4B9E-A5F1-3D2C6E8F0A19}}
AppName=Snipark
AppVersion={#AppVersion}
AppVerName=Snipark {#AppVersion}
AppPublisher=RainVice
AppPublisherURL=https://github.com/RainVice/Snipark
AppSupportURL=https://github.com/RainVice/Snipark/issues
AppUpdatesURL=https://github.com/RainVice/Snipark
DefaultDirName={autopf}\Snipark
DefaultGroupName=Snipark
AllowNoIcons=yes
DisableProgramGroupPage=auto
LicenseFile=..\LICENSE
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=Snipark-{#AppVersion}-x86_64-Setup
SetupIconFile=..\assets\Snipark.ico
UninstallDisplayIcon={app}\snipark.exe
UninstallDisplayName=Snipark
Compression=lzma2/ultra64
SolidCompression=yes
LZMAUseSeparateProcess=yes
WizardStyle=modern
CloseApplications=force
CloseApplicationsFilter=*.exe
RestartApplications=no
ShowLanguageDialog=auto
UsePreviousLanguage=no
MinVersion=10.0
#if VER >= EncodeVer(6, 3, 0)
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#else
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
#endif

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Default.isl,ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
english.LaunchAtLogin=Start Snipark automatically when signing in to Windows
chinesesimplified.LaunchAtLogin=登录 Windows 时自动启动 Snipark
english.RemoveUserDataPrompt=Do you also want to delete your local Snipark clipboard history and settings?%n%nFolder: %1%n%nChoose "No" to keep your data for future reinstallation.
chinesesimplified.RemoveUserDataPrompt=是否同时删除本地 Snipark 剪贴板历史记录和设置？%n%n目录：%1%n%n选择“否”将保留您的本地数据以便日后重装时继续使用。

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "{cm:LaunchAtLogin}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\snipark.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Snipark"; Filename: "{app}\snipark.exe"
Name: "{autodesktop}\Snipark"; Filename: "{app}\snipark.exe"; Tasks: desktopicon

[Registry]
; Matches Snipark's own HKCU Run value in crates/snipark-platform/src/windows_impl.rs
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Snipark"; ValueData: """{app}\snipark.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\snipark.exe"; Description: "{cm:LaunchProgram,Snipark}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\logs"

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
  Prompt: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    { Also remove HKCU Run entry if the user enabled launch-at-login inside Settings. }
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Snipark');

    { Snipark stores local data at %LocalAppData%\Snipark\Snipark\data (via directories::ProjectDirs). }
    DataDir := ExpandConstant('{localappdata}\Snipark');
    if DirExists(DataDir) then
    begin
      Prompt := FmtMessage(CustomMessage('RemoveUserDataPrompt'), [DataDir]);
      { Default to IDNO (keep user data) per doc/14-release.md and silent-uninstall safety. }
      if SuppressibleMsgBox(Prompt, mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
      begin
        DelTree(DataDir, True, True, True);
      end;
    end;
  end;
end;
