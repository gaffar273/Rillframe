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
    # The desktop app is the same Avalonia project that build.sh publishes for Linux.
    if (!(Get-Command dotnet -ErrorAction SilentlyContinue)) {
        throw 'Install the .NET 10 SDK (https://dotnet.microsoft.com/download), then run build.ps1 again.'
    }
    $app = 'dist\app'
    if (Test-Path $app) { Remove-Item -Recurse -Force $app }
    # Native libraries (Skia, libvlc) stay beside Rillframe.exe so libvlc finds its plugins.
    dotnet publish desktop\Rillframe.csproj -c Release -r win-x64 --self-contained true `
        -p:PublishSingleFile=true -o $app --nologo
    if ($LASTEXITCODE) { throw 'Desktop compilation failed' }
    Get-ChildItem $app -Filter *.pdb | Remove-Item -Force
    Copy-Item -LiteralPath target\release\cutline-engine.exe -Destination $app -Force
    New-Item -ItemType Directory -Force "$app\Sample" | Out-Null
    Get-ChildItem desktop\Sample -File | Where-Object Name -ne "Sintel.mp4" | Copy-Item -Destination "$app\Sample" -Force
    if ($Setup) {
        $iscc = (Get-Command iscc -ErrorAction SilentlyContinue).Source
        if (!$iscc) { $iscc = Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe' }
        & $iscc /Qp desktop\cutline.iss
        if ($LASTEXITCODE) { throw 'Installer compilation failed' }
    }
} finally { Pop-Location }



