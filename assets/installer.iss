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
