"""Builds an hour-long source and checks a full 320x180 render with picture and audio,
finishing edits near the end and source-byte preservation. Same check as hour-edit.ps1.

Run: python3 tests/hour_edit.py [path to ffmpeg]   (defaults to ffmpeg on PATH)
"""
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from engine_cli import ROOT, engine_path, filmcraft_cli, request

TICKS = 254016000000


def digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def main():
    ffmpeg = sys.argv[1] if len(sys.argv) > 1 else shutil.which("ffmpeg")
    if not ffmpeg:
        sys.exit("Needs ffmpeg: sudo apt install ffmpeg, or pass its path.")
    engine = engine_path()
    cli, _ = filmcraft_cli(engine)
    qa = Path(tempfile.mkdtemp(prefix="Cutline-hour-"))
    session = str(qa / "Session")

    def edit(args):
        args["session"] = session
        return request(engine, args, quiet=True)

    fixture, source = qa / "base.mp4", qa / "Hour source.mp4"
    subprocess.run([ffmpeg, "-v", "error", "-i", str(ROOT / "desktop" / "Sample" / "Sintel.mp4"), "-ss", "12", "-t", "8",
                    "-vf", "scale=320:180,fps=12", "-c:v", "libx264", "-g", "12", "-c:a", "aac", "-ar", "48000",
                    str(fixture)], check=True)
    subprocess.run([ffmpeg, "-v", "error", "-stream_loop", "-1", "-i", str(fixture), "-t", "3600", "-map", "0:v",
                    "-map", "0:a", "-c", "copy", str(source)], check=True)
    original_hash = digest(source)
    edit({"cmd": "create", "name": "Hour sequence"})
    r = edit({"cmd": "add", "paths": [str(source)]})
    edit({"cmd": "edit", "action": {"op": "format", "width": 320, "height": 180, "fps": 12}})
    item = r["timeline"]["media"][0]["id"]
    edit({"cmd": "edit", "action": {"op": "place", "item": item, "at": 0, "duration": 3600}})
    edit({"cmd": "edit", "action": {"op": "split", "at": 3590}})
    clips = edit({"cmd": "status"})["timeline"]["clips"]
    video = next(c["id"] for c in clips if c["track"] == "V1" and c["start"] == 3590)
    audio = next(c["id"] for c in clips if c["track"] == "A1" and c["start"] == 3590)
    original = edit({"cmd": "preview", "seconds": 3594})
    edit({"cmd": "edit", "action": {"op": "grade", "clip": video,
                                     "controls": {"exposure": 1.1, "temperature": 20, "contrast": 15.0}}})
    edit({"cmd": "edit", "action": {"op": "effect", "clip": video, "effect": "gaussian_blur",
                                     "parameter": "blurriness", "value": 9}})
    edit({"cmd": "edit", "action": {"op": "gain", "clip": audio, "db": -4}})
    graded = edit({"cmd": "preview", "seconds": 3594})
    if digest(original["path"]) == digest(graded["path"]):
        sys.exit("Rendered grade did not change the frame")
    if edit({"cmd": "status"})["timeline"]["duration"] != 3600:
        sys.exit("Sequence duration is incorrect")
    print(f"Hour sequence verified. Rendering 43,200 frames in FilmCraft. QA folder {qa}", flush=True)
    clock = time.monotonic()
    out = edit({"cmd": "export"})
    probe = json.loads(subprocess.run([str(cli), "probe", out["path"]], check=True, capture_output=True,
                                      text=True).stdout)
    seconds = probe["duration"] / TICKS
    if abs(seconds - 3600) > 0.12 or not probe.get("audio_streams") or digest(source) != original_hash:
        sys.exit("Final media verification failed")
    print(json.dumps({"seconds": seconds, "width": probe["video"]["width"], "height": probe["video"]["height"],
                      "elapsed_seconds": round(time.monotonic() - clock, 1), "file": out["path"]}, indent=2))


if __name__ == "__main__":
    main()
