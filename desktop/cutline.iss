[Setup]
AppId=Cutline.VideoStudio
AppName=Rillframe
AppVersion=0.3.0
DefaultDirName={localappdata}\Programs\Rillframe
DefaultGroupName=Rillframe
UsePreviousGroup=no
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=Rillframe-Setup
ArchitecturesAllowed=x64compatible
Compression=lzma2
SolidCompression=yes
UninstallDisplayIcon={app}\Rillframe.exe
WizardStyle=modern
[InstallDelete]
Type: files; Name: "{app}\Cutline.exe"
Type: files; Name: "{userprograms}\Cutline\Cutline.lnk"
Type: dirifempty; Name: "{userprograms}\Cutline"
Type: files; Name: "{userappdata}\Blackmagic Design\DaVinci Resolve\Support\Fusion\Scripts\Utility\Cutline Import Timeline.py"
[Files]
Source: "..\dist\Rillframe.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\cutline-engine.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\Sample\*"; DestDir: "{app}\Sample"; Flags: ignoreversion
Source: "..\resolve\Rillframe Import Timeline.py"; DestDir: "{userappdata}\Blackmagic Design\DaVinci Resolve\Support\Fusion\Scripts\Utility"; Flags: ignoreversion
[Icons]
Name: "{group}\Rillframe"; Filename: "{app}\Rillframe.exe"

