#!/usr/bin/env python3
"""The LETTER-to-WINDOW workflow through the engine, as the desktop drives it, repeated in fresh
sessions. Linux and Windows; the older scene-revision.ps1 remains for Windows.

Each run makes six one-word title sources with opaque, shuffled names, adds them to the bin in a
random order, asks for a one-second cutaway showing LETTER at the playhead, previews and accepts
it, grades and moves it, then asks:

    Swap the picture in this selected cutaway for the source showing the word WINDOW, starting
    one second into that source. Keep the timing, effects, sound, and ending.

and checks the accepted timeline: the selected occurrence shows WINDOW from 1 s, keeps its timing,
grade and sound, and nothing else changed. Every run is recorded in a JSON log.

    tests/scene_revision.py --gguf model.gguf [--server llama-server] [--runs 5] [--long]
    tests/scene_revision.py --api http://host/v1 --model name [--vision]
    tests/scene_revision.py --mock            (stand-in model: checks the engine, not a model)
"""
import argparse
import json
import os
import random
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from engine_cli import engine_path, filmcraft_cli, request  # noqa: E402

WORDS = ["ARRIVAL", "GARDEN", "WINDOW", "ANSWER", "LETTER", "DEPARTURE"]
SWAP = ("Swap the picture in this selected cutaway for the source showing the word WINDOW, starting one second "
        "into that source. Keep the timing, effects, sound, and ending.")
ADD = ("Place a one-second picture-only cutaway showing the word LETTER here at the playhead. "
       "Preserve the underlying sound and sequence length.")


class Run:
    def __init__(self, engine, session):
        self.engine, self.session, self.events = engine, session, []

    def __call__(self, **req):
        req["session"] = str(self.session)
        proc = subprocess.Popen([str(self.engine)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")
        proc.stdin.write(json.dumps(req))
        proc.stdin.close()
        result = None
        for line in proc.stdout:
            msg = json.loads(line) if line.strip() else {}
            if "event" in msg:
                self.events.append(msg["event"])
                print("   ", msg["event"], flush=True)
            elif msg:
                result = msg
                break
        proc.wait()
        if not result or not result.get("ok"):
            raise RuntimeError((result or {}).get("error", "no reply"))
        return result["result"]


def cli(exe, *args, stdin=None):
    out = subprocess.run([str(exe), "--compact", *args], input=stdin, capture_output=True, text=True)
    if out.returncode:
        raise RuntimeError(out.stderr or out.stdout)
    return out.stdout


def sources(exe, folder, rng, refs=None):
    """Six slates with opaque names in a shuffled order, and an audible bed."""
    names = [f"C{n:03d}.mp4" for n in rng.sample(range(1000), len(WORDS))]
    paths = {}
    for word, name in zip(WORDS, names):
        project = folder / f"{word}.fcproj"
        lines = [{"id": "file.newSequence", "params": {"name": "Slate", "width": 640, "height": 360, "fps": 24}},
                 {"id": "graphics.newText", "params": {"text": word, "time": 0, "seconds": 4, "size": 78}}]
        cli(exe, "--save-as", str(project), "run", "-", stdin="\n".join(json.dumps(l) for l in lines) + "\n")
        cli(exe, "--project", str(project), "export", str(folder / name), "--format", "h264")
        if refs:
            cli(exe, "--project", str(project), "render", "--seconds", "1", "--out", str(refs / f"{word}.png"))
        paths[word] = folder / name
    bed = folder / f"B{rng.randrange(1000):03d}.mp4"
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=24:d=14", "-f", "lavfi", "-i",
                    "sine=f=330:d=14", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", str(bed)], check=True)
    return paths, bed


def long_timeline(exe, folder, slates):
    """A four-hour sequence of 3,600 linked placements, built by repeating native track items."""
    pool, native = folder / "Bin.fcproj", folder / "Long timeline.fcproj"
    lines = [{"id": "file.newSequence", "params": {"name": "Four hours", "width": 640, "height": 360, "fps": 24}},
             {"id": "file.import", "params": {"paths": [str(p) for p in slates]}}]
    cli(exe, "--save-as", str(pool), "run", "-", stdin="\n".join(json.dumps(l) for l in lines) + "\n")
    tree = json.loads(cli(exe, "--project", str(pool), "inspect", "project"))
    ids = [c["item"] for c in tree["root"]["children"] if c["type"] == "Movie"]
    place = {"id": "timeline.place", "params": {"items": ids, "frame": 0, "track": "V1", "audioTrack": "A1"}}
    cli(exe, "--project", str(pool), "--save-as", str(native), "run", "-", stdin=json.dumps(place) + "\n")
    doc = json.loads(native.read_text(encoding="utf-8"))
    seq = doc["project"]["items"][str(doc["view"]["active_sequence"])]["kind"]["Sequence"]
    start = int(doc["project"]["next_id"])
    for track in (seq["video_tracks"][0], seq["audio_tracks"][0]):
        templates = track["items"]
        assert len(templates) == 4
        items = []
        for i in range(3600):
            copy = dict(templates[i % 4])
            copy["start"] = i * int(copy["duration"])
            copy["link"] = start + 3 * i
            copy["id"] = copy["link"] + (1 if track["kind"] == "Video" else 2)
            items.append(copy)
        track["items"] = items
    doc["project"]["next_id"] = start + 10800
    native.write_text(json.dumps(doc), encoding="utf-8")
    return native


def one_run(engine, exe, config, root, index, seed, long):
    rng = random.Random(seed)
    folder = root / f"run{index}"
    folder.mkdir()
    paths, bed = sources(exe, folder, rng)
    if os.environ.get("MOCK_PROPOSE_FILE"):
        # The stand-in model proposes the ARRIVAL slate: a real file that shows the wrong word.
        Path(os.environ["MOCK_PROPOSE_FILE"]).write_text(paths["ARRIVAL"].name)
    record = {"run": index, "seed": seed, "names": {w: p.name for w, p in paths.items()}, "long": long}
    run = Run(engine, folder / "Edit")
    started = time.monotonic()
    try:
        bin_order = list(WORDS)
        rng.shuffle(bin_order)
        record["binOrder"] = [paths[w].name for w in bin_order]
        duration = 14400 if long else 14
        anchor, moved = duration - 7, duration - 4
        if long:
            others = [paths[w] for w in bin_order if w not in ("LETTER", "WINDOW")]
            # Four 4-second slates repeated 900 times; LETTER and WINDOW arrive later in the bin.
            run(cmd="create", name="Four hours", existing=str(long_timeline(exe, folder, others)))
            r = run(cmd="add", paths=[str(paths[w]) for w in bin_order if w in ("LETTER", "WINDOW")])
        else:
            run(cmd="create", name="Revision proof")
            r = run(cmd="add", paths=[str(paths[w]) for w in bin_order[:3]] + [str(bed)] + [str(paths[w]) for w in bin_order[3:]])
            run(cmd="edit", action={"op": "format", "width": 640, "height": 360, "fps": 24})
            bed_id = next(m["id"] for m in r["timeline"]["media"] if m["name"] == bed.name)
            r = run(cmd="edit", action={"op": "place", "item": bed_id, "at": 0, "duration": duration})
        under = next(c for c in r["timeline"]["clips"] if c["track"] == "V1" and c["start"] <= anchor < c["end"])
        base = r["head"]
        audio = [c for c in r["timeline"]["clips"] if c["track"].startswith("A")]
        record["ids"] = {m["name"]: m["id"] for m in r["timeline"]["media"]}
        r = run(cmd="run", plan_only=True, brief=ADD, config=config, focus={"at": anchor, "clip": under["id"], "revision": base})
        assert r["head"] == base and "cutaway" in r["task"]["operations"], f"unexpected plan: {r['task']['feedback']}"
        preview = run(cmd="preview_plan", config=config)
        r = run(cmd="accept_plan", preview=preview["preview"])
        letter = record["ids"][paths["LETTER"].name]
        shot = [c for c in r["timeline"]["clips"] if c["track"] != "V1" and c["track"].startswith("V")]
        assert len(shot) == 1 and shot[0]["item"] == letter and shot[0]["start"] == anchor and shot[0]["end"] == anchor + 1, f"wrong cutaway: {shot}"
        occurrence = shot[0]["id"]
        run(cmd="edit", action={"op": "grade", "clip": occurrence, "controls": {"contrast": 14.0}})
        r = run(cmd="edit", action={"op": "move", "clip": occurrence, "at": moved, "track": shot[0]["track"]})
        before = {c["id"]: c for c in r["timeline"]["clips"]}
        r = run(cmd="run", plan_only=True, brief=SWAP, config=config, focus={"at": moved + 0.5, "clip": occurrence, "revision": r["head"]})
        task = r["task"]
        record["swapAttempts"] = [{k: a.get(k) for k in ("name", "result", "proposedBy")} for a in task.get("attempts", [])]
        record["binding"] = (task.get("bindings") or [None])[0]
        assert task["operations"] == ["replace_picture"], f"no verified retake: {task['feedback']}"
        preview = run(cmd="preview_plan", config=config)
        r = run(cmd="accept_plan", preview=preview["preview"])
        after = {c["id"]: c for c in r["timeline"]["clips"]}
        swap, old = after[occurrence], before[occurrence]
        window = record["ids"][paths["WINDOW"].name]
        assert swap["item"] == window and swap["sourceIn"] == 1, f"wrong source: {swap}"
        for key in ("start", "end", "track", "effects", "link"):
            assert swap[key] == old[key], f"{key} changed"
        assert all(after.get(i) == c for i, c in before.items() if i != occurrence), "another clip changed"
        assert [c for c in r["timeline"]["clips"] if c["track"].startswith("A")] == audio and r["timeline"]["duration"] == duration
        record["result"] = "passed"
    except Exception as e:  # recorded, then reported
        record["result"] = f"failed: {e}"
    record["seconds"] = round(time.monotonic() - started, 1)
    record["events"] = run.events
    return record


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--gguf")
    p.add_argument("--server")
    p.add_argument("--api")
    p.add_argument("--model", default="")
    p.add_argument("--vision", action="store_true")
    p.add_argument("--mock", action="store_true")
    p.add_argument("--runs", type=int, default=5)
    p.add_argument("--long", action="store_true", help="also run the four-hour timeline case")
    p.add_argument("--log")
    a = p.parse_args()
    engine = engine_path()
    exe, info = filmcraft_cli(engine)
    root = Path(tempfile.mkdtemp(prefix="rillframe-scene-"))
    mock = None
    if a.mock:
        port = free_port()
        refs = root / "refs"
        refs.mkdir()
        sources(exe, root, random.Random(0), refs)  # reference frames of the vocabulary
        os.environ["FAKE_OCR_REFS"] = str(refs)
        os.environ["MOCK_PROPOSE_FILE"] = str(root / "propose.txt")
        mock = subprocess.Popen([sys.executable, str(Path(__file__).with_name("mock_model.py")), str(port)])
        time.sleep(1)
        config = {"mode": "api", "base": f"http://127.0.0.1:{port}/v1", "model": "fixture", "vision": True, "analyzeFootage": True}
    elif a.api:
        config = {"mode": "api", "base": a.api, "model": a.model, "vision": a.vision, "analyzeFootage": a.vision}
    else:
        gguf = a.gguf or (info.get("ggufs") or [None])[0]
        server = a.server or info.get("server")
        if not gguf or not server:
            sys.exit("Give --gguf and --server (llama-server), --api, or --mock.")
        config = {"mode": "local", "server": server, "gguf": gguf, "analyzeFootage": True, "vision": True}
    records = []
    cases = [(i, False) for i in range(a.runs)] + ([(a.runs, True)] if a.long else [])
    try:
        for index, long in cases:
            seed = random.randrange(1 << 30)
            print(f"Run {index + 1}{' (four-hour timeline)' if long else ''}, seed {seed}", flush=True)
            rec = one_run(engine, exe, config, root, index, seed, long)
            records.append(rec)
            print(f"  {rec['result']} in {rec['seconds']} s", flush=True)
    finally:
        if mock:
            mock.terminate()
    log = Path(a.log or root / "attempts.json")
    log.write_text(json.dumps({"config": {k: v for k, v in config.items() if k != "key"}, "runs": records}, indent=2))
    passed = sum(r["result"] == "passed" for r in records)
    print(f"{passed} of {len(records)} runs passed. Log: {log}")
    sys.exit(0 if passed == len(records) else 1)


if __name__ == "__main__":
    main()
