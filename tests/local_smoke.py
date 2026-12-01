"""Exercises local inference against the installed FilmCraft with generated media.

Same check as local-smoke.ps1, for Linux and Windows: needs llama-server and a GGUF model
that the engine can discover (or LLAMA_SERVER_PATH). Run: python3 tests/local_smoke.py
"""
import hashlib
import subprocess
import sys
import tempfile
from pathlib import Path

from engine_cli import engine_path, filmcraft_cli, request


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def main():
    engine = engine_path()
    cli, info = filmcraft_cli(engine)
    if not info.get("server") or not info.get("ggufs"):
        sys.exit("Needs llama-server and a GGUF model. Set LLAMA_SERVER_PATH or put a model in ~/.cache/huggingface.")
    qa = Path(tempfile.mkdtemp(prefix="Cutline-smoke-"))
    fixture, source = qa / "Source.fcproj", qa / "Intro.mp4"
    steps = ('{"id":"file.newSequence","params":{"name":"Source","width":320,"height":180,"fps":24}}\n'
             '{"id":"graphics.newText","params":{"text":"Intro","time":0,"seconds":3,"size":36}}\n')
    subprocess.run([str(cli), "--save-as", str(fixture), "run", "-"], input=steps, text=True, check=True,
                   stdout=subprocess.DEVNULL)
    subprocess.run([str(cli), "--project", str(fixture), "export", str(source), "--format", "h264"], check=True,
                   stdout=subprocess.DEVNULL)
    before = digest(source)
    session = qa / "Edit"
    request(engine, {"cmd": "create", "session": str(session), "name": "Smoke edit"})
    request(engine, {"cmd": "add", "session": str(session), "paths": [str(source)]})
    state = request(engine, {"cmd": "run", "session": str(session),
                             "config": {"mode": "local", "gguf": info["ggufs"][0], "server": info["server"]},
                             "brief": "Place the first two seconds of Intro.mp4 at the beginning. "
                                      "Add a timeline marker named Interview at 1 second."})
    timeline = state["timeline"]
    markers = timeline.get("markers", [])
    if (state.get("task") or timeline.get("duration") != 2 or len(markers) != 1
            or markers[0].get("text") != "Interview" or markers[0].get("at") != 1 or not timeline.get("clips")):
        sys.exit(f"Timeline differs from the brief. Inspect {session}")
    if digest(source) != before:
        sys.exit("Source bytes changed")
    print(f"Verified local model, two-second cut, marker and source bytes. Session at {session}")


if __name__ == "__main__":
    main()
