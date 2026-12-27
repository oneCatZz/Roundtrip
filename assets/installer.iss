; Windows 安装程序。由 GitHub Actions 调用：
;   ISCC /DVersion=0.2.0 /DSource=C:\...\roundtrip.exe assets\installer.iss
; 只装给当前用户，不需要管理员权限。卸载不会动集合文件夹和设置。

[Setup]
AppId=io.github.onecatzz.roundtrip
AppName=Roundtrip
AppVersion={#Version}
DefaultDirName={autopf}\Roundtrip
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
ShowLanguageDialog=auto
UninstallDisplayIcon={app}\Roundtrip.exe
SetupIconFile=Roundtrip.ico
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

; 简体中文译文取自 Inno Setup 6.7.1 源码的 Files/Languages/Unofficial，安装版的 Inno Setup 不带它
[Languages]
Name: "zh"; MessagesFile: "ChineseSimplified.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"

[Files]
Source: "{#Source}"; DestDir: "{app}"; DestName: "Roundtrip.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Roundtrip"; Filename: "{app}\Roundtrip.exe"
Name: "{autodesktop}\Roundtrip"; Filename: "{app}\Roundtrip.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Roundtrip.exe"; Description: "{cm:LaunchProgram,Roundtrip}"; Flags: nowait postinstall skipifsilent

; 应用内更新时带两个参数静默运行，见 src/update.rs：
;   /WAITPID=进程号   先等旧版退出，它退出前还要保存文件
;   /RELAUNCH=程序    结束时重新打开；没装成也打开，这时还是旧版
[Code]
// 句柄只有低 32 位有效，用 Longword 新旧版本的 Inno Setup 都能编译
function OpenProcess(Access: Longword; Inherit: Integer; Id: Longword): Longword;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(Handle: Longword; Milliseconds: Longword): Longword;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: Longword): Integer;
  external 'CloseHandle@kernel32.dll stdcall';

function InitializeSetup: Boolean;
var
  Id, Handle: Longword;
begin
  Result := True;
  Id := StrToIntDef(ExpandConstant('{param:WAITPID|0}'), 0);
  if Id = 0 then
    Exit;
  // $100000 是 SYNCHRONIZE；打不开说明已经退出了
  Handle := OpenProcess($100000, 0, Id);
  if Handle <> 0 then
  begin
    Result := WaitForSingleObject(Handle, 60000) = 0;
    CloseHandle(Handle);
  end;
end;

procedure DeinitializeSetup;
var
  App: String;
  Code: Integer;
begin
  App := ExpandConstant('{param:RELAUNCH|}');
  if App <> '' then
    Exec(App, '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;
