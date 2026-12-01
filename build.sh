#!/usr/bin/env bash
# Builds Rillframe on Linux: the Rust engine, the desktop app and an installable folder in
# dist/rillframe. Run ./build.sh --help for options.
set -euo pipefail
cd "$(dirname "$0")"

test=0 package=0
for arg in "$@"; do
    case "$arg" in
        --test) test=1 ;;
        --package) package=1 ;;
        -h|--help)
            echo "Usage: ./build.sh [--test] [--package]"
            echo "  --test     also run the engine tests (needs FilmCraft)"
            echo "  --package  also write dist/Rillframe-linux-<arch>.tar.gz"
            exit 0 ;;
        *) echo "Unknown option: $arg" >&2; exit 2 ;;
    esac
done

[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
[ -x "$HOME/.dotnet/dotnet" ] && export PATH="$HOME/.dotnet:$PATH"
export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1

missing=()
command -v cargo >/dev/null || missing+=("Rust (https://rustup.rs)")
command -v dotnet >/dev/null || missing+=(".NET 10 SDK (sudo apt install dotnet-sdk-10.0)")
command -v cc >/dev/null || missing+=("a C compiler (sudo apt install build-essential)")
if [ -z "${OPENSSL_LIB_DIR:-}" ] && ! pkg-config --exists openssl 2>/dev/null; then
    missing+=("OpenSSL headers (sudo apt install pkg-config libssl-dev)")
fi
if [ ${#missing[@]} -gt 0 ]; then
    echo "Rillframe needs these to build:" >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

case "$(uname -m)" in
    x86_64) arch=x64 ;;
    aarch64|arm64) arch=arm64 ;;
    *) echo "Unsupported processor: $(uname -m)" >&2; exit 1 ;;
esac

echo "==> Engine"
cargo build --release --locked
if [ "$test" = 1 ]; then
    cargo test --release --locked -- --include-ignored
fi

echo "==> Desktop app"
app=dist/rillframe
rm -rf "$app"
mkdir -p "$app/Sample" "$app/resolve"
dotnet publish desktop/Rillframe.csproj -c Release -r "linux-$arch" --self-contained true \
    -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true -o "$app" --nologo -v quiet
rm -f "$app"/*.pdb

cp target/release/cutline-engine "$app/"
find desktop/Sample -maxdepth 1 -type f ! -name 'Sintel.mp4' -exec cp {} "$app/Sample/" \;
cp resolve/*.py "$app/resolve/"
cp desktop/rillframe.svg "$app/"
cp packaging/linux/install.sh "$app/install.sh"
chmod +x "$app/Rillframe" "$app/cutline-engine" "$app/install.sh"

if [ "$package" = 1 ]; then
    tar -C dist -czf "dist/Rillframe-linux-$arch.tar.gz" rillframe
    echo "Package: dist/Rillframe-linux-$arch.tar.gz"
fi
echo "Built $app. Install it for this user with: $app/install.sh"
