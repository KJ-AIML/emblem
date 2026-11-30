; Inno Setup 6 script for Emblem (Windows x64, per-user install, no admin required).
; Invoked automatically by packaging\windows\build-release.ps1 when ISCC.exe is installed:
;   ISCC.exe /DAppVersion=0.1.0 /DStageDir=dist\Emblem /DIconFile=dist\Emblem.ico /DOutDir=dist packaging\windows\Emblem.iss

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef StageDir
  #define StageDir "..\..\dist\Emblem"
#endif
#ifndef IconFile
  #define IconFile "..\..\dist\Emblem.ico"
#endif
#ifndef OutDir
  #define OutDir "..\..\dist"
#endif

[Setup]
AppId={{8D6B6A37-4F31-4E53-9A4B-8872B8A6E4E1}
AppName=Emblem
AppVersion={#AppVersion}
AppVerName=Emblem {#AppVersion}
AppPublisher=Emblem
AppPublisherURL=https://github.com/KJ-AIML/emblem
AppSupportURL=https://github.com/KJ-AIML/emblem/issues
AppUpdatesURL=https://github.com/KJ-AIML/emblem/releases
; Must end in \Emblem so Emblem's R9 rule recognizes an installed release (world = Real).
DefaultDirName={localappdata}\Programs\Emblem
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutDir}
OutputBaseFilename=Emblem-{#AppVersion}-win-x64-setup
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\emblem.exe
UninstallDisplayName=Emblem
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
CloseApplicationsFilter=emblem.exe
RestartApplications=no
ChangesAssociations=yes
LicenseFile={#StageDir}\LICENSE

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#StageDir}\emblem.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\README.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Emblem"; Filename: "{app}\emblem.exe"; Comment: "Emblem Browser"
Name: "{autodesktop}\Emblem"; Filename: "{app}\emblem.exe"; Comment: "Emblem Browser"; Tasks: desktopicon

[Registry]
; Register Emblem as a per-user Windows web browser so it appears in Settings -> Apps -> Default apps
; and "Open with -> Emblem" for HTML files without taking over existing user defaults.
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Emblem"; ValueData: "Software\Clients\StartMenuInternet\Emblem\Capabilities"; Flags: uninsdeletevalue

Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem"; ValueType: string; ValueName: ""; ValueData: "Emblem"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\emblem.exe,0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\emblem.exe"""; Flags: uninsdeletekey

Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Emblem"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "A light, fast desktop browser"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\emblem.exe,0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities\Startmenu"; ValueType: string; ValueName: "StartMenuInternet"; ValueData: "Emblem"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities\URLAssociations"; ValueType: string; ValueName: "http"; ValueData: "EmblemURL"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities\URLAssociations"; ValueType: string; ValueName: "https"; ValueData: "EmblemURL"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities\FileAssociations"; ValueType: string; ValueName: ".htm"; ValueData: "EmblemHTML"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities\FileAssociations"; ValueType: string; ValueName: ".html"; ValueData: "EmblemHTML"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities\FileAssociations"; ValueType: string; ValueName: ".xhtml"; ValueData: "EmblemHTML"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Emblem\Capabilities\FileAssociations"; ValueType: string; ValueName: ".xht"; ValueData: "EmblemHTML"; Flags: uninsdeletekey

Root: HKCU; Subkey: "Software\Classes\EmblemURL"; ValueType: string; ValueName: ""; ValueData: "Emblem Web Link"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemURL"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemURL"; ValueType: string; ValueName: "FriendlyTypeName"; ValueData: "Emblem Web Link"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemURL\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\emblem.exe,0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemURL\Application"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Emblem"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemURL\Application"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "A light, fast desktop browser"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemURL\Application"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\emblem.exe,0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemURL\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\emblem.exe"" -- ""%1"""; Flags: uninsdeletekey

Root: HKCU; Subkey: "Software\Classes\EmblemHTML"; ValueType: string; ValueName: ""; ValueData: "Emblem HTML Document"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemHTML"; ValueType: string; ValueName: "FriendlyTypeName"; ValueData: "Emblem HTML Document"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemHTML\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\emblem.exe,0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemHTML\Application"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Emblem"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemHTML\Application"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "A light, fast desktop browser"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemHTML\Application"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\emblem.exe,0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\EmblemHTML\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\emblem.exe"" -- ""%1"""; Flags: uninsdeletekey

Root: HKCU; Subkey: "Software\Classes\.htm\OpenWithProgids"; ValueType: string; ValueName: "EmblemHTML"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.html\OpenWithProgids"; ValueType: string; ValueName: "EmblemHTML"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.xhtml\OpenWithProgids"; ValueType: string; ValueName: "EmblemHTML"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.xht\OpenWithProgids"; ValueType: string; ValueName: "EmblemHTML"; ValueData: ""; Flags: uninsdeletevalue

Root: HKCU; Subkey: "Software\Classes\Applications\emblem.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Emblem"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\emblem.exe\SupportedTypes"; ValueType: string; ValueName: ".htm"; ValueData: ""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\emblem.exe\SupportedTypes"; ValueType: string; ValueName: ".html"; ValueData: ""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\emblem.exe\SupportedTypes"; ValueType: string; ValueName: ".xhtml"; ValueData: ""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\emblem.exe\SupportedTypes"; ValueType: string; ValueName: ".xht"; ValueData: ""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\emblem.exe\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\emblem.exe"" -- ""%1"""; Flags: uninsdeletekey

Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\emblem.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\emblem.exe"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\emblem.exe"; ValueType: string; ValueName: "Path"; ValueData: "{app}"; Flags: uninsdeletekey

[Run]
Filename: "{app}\emblem.exe"; Description: "{cm:LaunchProgram,Emblem}"; Flags: nowait postinstall skipifsilent

[Code]
function HasWebView2Runtime(): Boolean;
var
  Ver: String;
  ClientKey: String;
begin
  ClientKey := 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  Result :=
    (RegQueryStringValue(HKLM64, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0')) or
    (RegQueryStringValue(HKLM64, ClientKey, 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0')) or
    (RegQueryStringValue(HKCU, ClientKey, 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0'));
end;

function InitializeSetup(): Boolean;
var
  ErrCode: Integer;
begin
  Result := True;
  if not HasWebView2Runtime() then
  begin
    if MsgBox(
      'Microsoft Edge WebView2 Runtime was not detected on this PC.' + #13#10 + #13#10 +
      'Emblem requires WebView2 Runtime to display web pages. Would you like to open Microsoft''s download page now?',
      mbInformation, MB_YESNO) = IDYES then
    begin
      ShellExec('open', 'https://developer.microsoft.com/en-us/microsoft-edge/webview2/', '', '', SW_SHOWNORMAL, ewNoWait, ErrCode);
    end;
  end;
end;
