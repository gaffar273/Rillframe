param([switch]$Test, [switch]$Setup)
$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    if (!(Get-Command cargo -ErrorAction SilentlyContinue)) {
        $tools = (New-Object -ComObject Scripting.FileSystemObject).GetFolder((Join-Path $env:LOCALAPPDATA 'CutlineBuild')).ShortPath
        if (!(Test-Path "$tools\cargo\bin\cargo.exe")) {
            throw 'Install Rust with a Windows linker, then run build.ps1 again.'
        }
        $env:RUSTUP_HOME = Join-Path $tools 'rustup'
        $env:CARGO_HOME = Join-Path $tools 'cargo'
        $env:Path = "$tools\tools;$env:CARGO_HOME\bin;$env:Path"
    }
    cargo build --release --locked
    if ($LASTEXITCODE) { throw 'Rust compilation failed' }
    if ($Test) {
        cargo test --release --locked -- --include-ignored
        if ($LASTEXITCODE) { throw 'Engine tests failed' }
    }
    New-Item -ItemType Directory -Force dist | Out-Null
    Copy-Item -LiteralPath target\release\cutline-engine.exe -Destination dist\cutline-engine.exe -Force
    $csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    $wpf = Join-Path (Split-Path $csc) 'WPF'
    $sources = (Get-ChildItem -Path desktop -Filter '*.cs').FullName
    & $csc /nologo /optimize+ /target:winexe /out:dist\Rillframe.exe /r:System.Web.Extensions.dll /r:System.Xaml.dll "/r:$wpf\PresentationFramework.dll" "/r:$wpf\PresentationCore.dll" "/r:$wpf\WindowsBase.dll" /resource:desktop\Studio.xaml,Studio.xaml /resource:desktop\ModelConnection.xaml,ModelConnection.xaml $sources
    if ($LASTEXITCODE) { throw 'Desktop compilation failed' }
    New-Item -ItemType Directory -Force dist\Sample | Out-Null
    Get-ChildItem desktop\Sample -File | Where-Object Name -ne "Sintel.mp4" | Copy-Item -Destination dist\Sample -Force
    if ($Setup) {
        $iscc = (Get-Command iscc -ErrorAction SilentlyContinue).Source
        if (!$iscc) { $iscc = Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe' }
        & $iscc /Qp desktop\cutline.iss
        if ($LASTEXITCODE) { throw 'Installer compilation failed' }
    }
} finally { Pop-Location }



