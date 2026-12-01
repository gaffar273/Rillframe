"""Shared helpers for the end-to-end scripts: find the built engine and talk to it."""
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXE = ".exe" if os.name == "nt" else ""


def engine_path():
    """The engine from the latest build: dist/app on Windows, dist/rillframe on Linux."""
    override = os.environ.get("CUTLINE_ENGINE")
    if override:
        return Path(override)
    for folder in ("app", "rillframe"):
        candidate = ROOT / "dist" / folder / ("cutline-engine" + EXE)
        if candidate.is_file():
            return candidate
    sys.exit("Build Rillframe first (build.sh on Linux, build.ps1 on Windows).")


def request(engine, args, quiet=False):
    """Send one request and return its result, printing progress events as they arrive."""
    proc = subprocess.Popen([str(engine)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                            encoding="utf-8")
    proc.stdin.write(json.dumps(args))
    proc.stdin.close()
    result = None
    for line in proc.stdout:
        if not line.strip():
            continue
        message = json.loads(line)
        if "event" in message:
            if not quiet:
                print(message["event"], flush=True)
        else:
            result = message
            break
    proc.wait()
    if result is None:
        raise RuntimeError("Engine returned no result")
    if not result.get("ok"):
        raise RuntimeError(result.get("error"))
    return result["result"]


def filmcraft_cli(engine):
    info = request(engine, {"cmd": "discover"}, quiet=True)
    if not info.get("filmcraft"):
        sys.exit("FilmCraft was not found. Set FILMCRAFT_PATH and FILMCRAFT_CLI_PATH.")
    return Path(os.environ.get("FILMCRAFT_CLI_PATH") or Path(info["filmcraft"]).with_name("filmcraft-cli" + EXE)), info
