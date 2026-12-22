; 鸿雁（Rust 版）安装程序（Inno Setup 6），按用户安装，不要管理员权限。
;
; packaging/build.ps1 检查通过后生成：
;   ISCC.exe /DAppVersion=0.1.0 packaging\hongyan.iss   ->  dist\Hongyan-Setup-<版本>.exe
;
; 和原来的 Python 版用不同的 AppId 和安装文件夹，数据、单实例、开机启动项也都分开：
; 可以都装着、同时开着。原来的资料由程序第一次启动时询问后复制一份。
; 卸载从不悄悄删除用户数据：勾选了才删。数据在 %LOCALAPPDATA%\Hongyan-rs（crates/hy-mcp DATA_FOLDER），
; 或（用户目录写不了的电脑）程序旁的 HongyanData。

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#define AppExe "hongyan.exe"

[Setup]
AppId={{6C1B0B52-3C0E-4B0C-9B0E-8D0C9F6E2A71}
AppName=鸿雁
AppVersion={#AppVersion}
AppVerName=鸿雁 {#AppVersion}
AppPublisher=鸿雁
DefaultDirName={autopf}\Hongyan-rs
DefaultGroupName=鸿雁
DisableProgramGroupPage=yes
ShowLanguageDialog=auto
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=Hongyan-rs-Setup-{#AppVersion}
SetupIconFile=..\crates\hy-desktop\hongyan.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName=鸿雁
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; 运行中的鸿雁持有它（crates/hy-desktop/src/single.rs）。
AppMutex=Hongyan-rs.SingleInstance
CloseApplications=yes
; 有些公司电脑不许写注册表，写不了卸载项会让整个安装失败：改用 {app}\Uninstall-Hongyan.cmd
; （或开始菜单里的卸载项）卸载。
CreateUninstallRegKey=no
; 告诉资源管理器 .eml 的打开方式变了（任务 emlassoc）。
ChangesAssociations=yes

[Languages]
; 按 Windows 界面语言选，选不出时用英文。
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zh"; MessagesFile: "compiler:Default.isl,zh.isl"

[CustomMessages]
zh.DirNote=如果本机安全策略禁止程序写入用户目录（AppData），请选择其他磁盘上的文件夹，例如 D:\Programs\Hongyan。
zh.StartMenuIcon=创建开始菜单快捷方式（本机若禁止写入用户目录会跳过）
zh.DesktopIcon=创建桌面快捷方式
zh.EmlAssoc=双击 .eml 邮件文件时用鸿雁打开（只读查看，可回复、转发）
zh.EmlType=邮件文件
zh.LaunchNow=立即启动鸿雁
zh.RemoveDataTitle=卸载鸿雁
zh.RemoveDataText=鸿雁已从本机移除。本机保存的邮件缓存、草稿和登录信息（均已加密）默认保留。原来的 Python 版有自己的数据，不受影响。
zh.RemoveDataBox=同时删除本机的鸿雁数据（不可恢复）
zh.RemoveDataOk=确定
zh.App=鸿雁（新版）
zh.Uninstall=卸载鸿雁（新版）
en.DirNote=If security policy on this computer blocks programs from writing to your profile (AppData), choose a folder on another drive, for example D:\Programs\Hongyan.
en.StartMenuIcon=Create Start menu shortcuts (skipped if this computer does not allow it)
en.DesktopIcon=Create a desktop shortcut
en.EmlAssoc=Open .eml message files with Hongyan (read-only; you can reply and forward)
en.EmlType=Mail message
en.LaunchNow=Start Hongyan now
en.RemoveDataTitle=Uninstall Hongyan
en.RemoveDataText=Hongyan was removed. The mail cache, drafts and sign-in saved on this computer (all encrypted) are kept. The earlier Python version has its own data and is not affected.
en.RemoveDataBox=Also delete Hongyan data on this computer (cannot be undone)
en.RemoveDataOk=OK
en.App=Hongyan (new)
en.Uninstall=Uninstall Hongyan (new)

[Tasks]
Name: "startmenuicon"; Description: "{cm:StartMenuIcon}"
Name: "desktopicon"; Description: "{cm:DesktopIcon}"; Flags: unchecked
Name: "emlassoc"; Description: "{cm:EmlAssoc}"

[Files]
Source: "..\dist\Hongyan-rs\*"; DestDir: "{app}"; Excludes: "HongyanData\*,debug.log"; Flags: ignoreversion recursesubdirs createallsubdirs
; 卸载程序会先把自己复制到 %TEMP%；这个脚本给写不了 TEMP 的电脑换个地方。
Source: "Uninstall-Hongyan.cmd"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{cm:App}"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; Tasks: startmenuicon
Name: "{autodesktop}\{cm:App}"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; Tasks: desktopicon
Name: "{autoprograms}\{cm:Uninstall}"; Filename: "{app}\Uninstall-Hongyan.cmd"; WorkingDir: "{app}"; IconFilename: "{app}\{#AppExe}"; Tasks: startmenuicon

[Registry]
; 当前用户的 .eml 打开方式（HKCU）。公司电脑不许写时 noerror 让安装继续；以前选过别的邮件程序时，
; Windows 可能还会问一次用哪个打开。
Root: HKCU; Subkey: "Software\Classes\HongyanRs.eml"; ValueType: string; ValueData: "{cm:EmlType}"; Flags: uninsdeletekey noerror; Tasks: emlassoc
Root: HKCU; Subkey: "Software\Classes\HongyanRs.eml\DefaultIcon"; ValueType: string; ValueData: "{app}\{#AppExe},0"; Flags: noerror; Tasks: emlassoc
Root: HKCU; Subkey: "Software\Classes\HongyanRs.eml\shell\open\command"; ValueType: string; ValueData: """{app}\{#AppExe}"" ""%1"""; Flags: noerror; Tasks: emlassoc
Root: HKCU; Subkey: "Software\Classes\.eml"; ValueType: string; ValueData: "HongyanRs.eml"; Flags: noerror; Tasks: emlassoc
Root: HKCU; Subkey: "Software\Classes\.eml\OpenWithProgids"; ValueType: none; ValueName: "HongyanRs.eml"; Flags: uninsdeletevalue noerror; Tasks: emlassoc

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchNow}"; Flags: nowait postinstall skipifsilent

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  EmlKey = 'Software\Classes\.eml';

procedure InitializeWizard;
var
  Note: TNewStaticText;
begin
  Note := TNewStaticText.Create(WizardForm);
  Note.Parent := WizardForm.SelectDirPage;
  Note.Left := WizardForm.DirEdit.Left;
  Note.Top := WizardForm.DirEdit.Top + WizardForm.DirEdit.Height + ScaleY(16);
  Note.Width := WizardForm.SelectDirPage.ClientWidth - Note.Left;
  Note.AutoSize := False;
  Note.WordWrap := True;
  Note.Height := ScaleY(48);
  Note.Caption := CustomMessage('DirNote');
end;

function AskRemoveData: Boolean;
var
  Form: TSetupForm;
  Text: TNewStaticText;
  Box: TNewCheckBox;
  Ok: TNewButton;
begin
  Result := False;
  Form := CreateCustomForm(ScaleX(420), ScaleY(166), False, True);
  try
    Form.Caption := CustomMessage('RemoveDataTitle');
    Text := TNewStaticText.Create(Form);
    Text.Parent := Form;
    Text.Left := ScaleX(16); Text.Top := ScaleY(16);
    Text.Width := Form.ClientWidth - ScaleX(32); Text.Height := ScaleY(64);
    Text.AutoSize := False; Text.WordWrap := True;
    Text.Caption := CustomMessage('RemoveDataText');
    Box := TNewCheckBox.Create(Form);
    Box.Parent := Form;
    Box.Left := ScaleX(16); Box.Top := ScaleY(88);
    Box.Width := Form.ClientWidth - ScaleX(32); Box.Height := ScaleY(20);
    Box.Caption := CustomMessage('RemoveDataBox');
    Box.Checked := False;
    Ok := TNewButton.Create(Form);
    Ok.Parent := Form;
    Ok.Caption := CustomMessage('RemoveDataOk');
    Ok.Width := ScaleX(88); Ok.Height := ScaleY(26);
    Ok.Left := Form.ClientWidth - Ok.Width - ScaleX(16);
    Ok.Top := Form.ClientHeight - Ok.Height - ScaleY(12);
    Ok.ModalResult := mrOk; Ok.Default := True;
    Form.ActiveControl := Ok;
    { 关掉窗口或按 Esc 就是不删。 }
    Result := (Form.ShowModal = mrOk) and Box.Checked;
  finally
    Form.Free;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    { 开机自动启动指向这一份时随程序删掉。 }
    if RegQueryStringValue(HKEY_CURRENT_USER, RunKey, 'Hongyan-rs', Command) and
       (Pos(Lowercase(ExpandConstant('{app}\')), Lowercase(Command)) > 0) then
      RegDeleteValue(HKEY_CURRENT_USER, RunKey, 'Hongyan-rs');
    { .eml 现在归这一份时才放手：原来的 Python 版登记过就还给它，否则清空。 }
    if RegQueryStringValue(HKEY_CURRENT_USER, EmlKey, '', Command) and (Command = 'HongyanRs.eml') then
      if RegKeyExists(HKEY_CURRENT_USER, 'Software\Classes\Hongyan.eml') then
        RegWriteStringValue(HKEY_CURRENT_USER, EmlKey, '', 'Hongyan.eml')
      else
        RegDeleteValue(HKEY_CURRENT_USER, EmlKey, '');
  end;
  if CurUninstallStep = usPostUninstall then
  begin
    if (not UninstallSilent) and AskRemoveData then
    begin
      DelTree(ExpandConstant('{localappdata}\Hongyan-rs'), True, True, True);
      DelTree(ExpandConstant('{app}\HongyanData'), True, True, True);
    end;
    RemoveDir(ExpandConstant('{app}'));  { 空了才删得掉：留着的用户数据还在。 }
  end;
end;
