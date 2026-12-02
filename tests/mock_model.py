#!/usr/bin/env python3
"""An OpenAI-style chat endpoint that stands in for the editing model, for dry runs of
tests/scene_revision.py and the desktop app. It is deliberately unhelpful in the ways a real
small model has been: it proposes the source named by MOCK_PROPOSE, or by the contents of the file
MOCK_PROPOSE_FILE (a source that shows the wrong word), and, for a retake, names an occurrence other than the selected one.

Requests to transcribe or describe an image are answered by reading the image's pixels with
tests/fake_ocr.py (set FAKE_OCR_REFS), so the engine's checks see what is really on screen.

    python3 tests/mock_model.py <port>
"""
import base64
import json
import os
import re
import subprocess
import sys
import tempfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

OCR = Path(__file__).with_name("fake_ocr.py")


def read(url):
    png = base64.b64decode(url.split(",", 1)[1])
    with tempfile.NamedTemporaryFile(suffix=".png", delete=False) as f:
        f.write(png)
    try:
        return subprocess.run([sys.executable, str(OCR), f.name, "stdout"], capture_output=True, text=True).stdout.strip()
    finally:
        os.unlink(f.name)


def images(content):
    return [p["image_url"]["url"] for p in content if isinstance(p, dict) and p.get("type") == "image_url"] if isinstance(content, list) else []


def context(content):
    text = content if isinstance(content, str) else next((p["text"] for p in content if p.get("type") == "text"), "{}")
    try:
        return json.loads(text)
    except ValueError:
        return {}


def plan(ctx, schema):
    brief = ctx.get("brief", "")
    media = ctx.get("timeline", {}).get("media", [])
    wanted = os.environ.get("MOCK_PROPOSE", "")
    if os.environ.get("MOCK_PROPOSE_FILE") and os.path.isfile(os.environ["MOCK_PROPOSE_FILE"]):
        wanted = Path(os.environ["MOCK_PROPOSE_FILE"]).read_text().strip()
    pick = next((m for m in media if m.get("name") == wanted), None) or next((m for m in media if m.get("type") == "Movie"), media[0] if media else {})
    # Use one of the labels the schema offers for that source, as a real model must.
    offered = re.findall(r'"([^"]*\[item (\d+)[^"]*)"', schema)
    label = next((l for l, i in offered if i == str(pick.get("id"))), f"{pick.get('name')} [item {pick.get('id')}]")
    focus = ctx.get("focus") or {}
    if re.search(r"\b(swap|replace)\b", brief, re.I):
        selected = ((focus.get("selected") or {}).get("current") or {}).get("clip")
        others = [c["id"] for c in ctx.get("timeline", {}).get("clips", []) if c.get("id") != selected and str(c.get("track", "")).startswith("V")]
        shot = {"choice": label, "clip": others[0] if others else selected, "source": 0.0}
        return {"plan": [{"operation": "replace_picture_keep_timing_and_audio", "instruction": "Replace the selected shot's picture.", "shot": shot}]}
    at = focus.get("originalPlayhead", 0)
    shot = {"choice": label, "at": at, "source": 0.0, "duration": 1.0}
    return {"plan": [{"operation": "overlay_picture_keep_audio", "instruction": "Add the cutaway at the playhead.", "shot": shot}]}


def answer(body):
    system = body["messages"][0]["content"]
    content = body["messages"][1]["content"]
    if system == "You transcribe text from images.":
        return {"text": read(images(content)[0])}
    if system == "You log source footage for an editor.":
        words = [read(u) for u in images(content)]
        seen = " then ".join(w for w in words if w)
        return {"description": f"A title card with the text {seen}." if seen else "Colour test pattern."}
    if system.startswith("Determine the requested edit scope"):
        direction = context(content).get("direction", "")
        return {"scope": "retake" if re.search(r"\b(swap|replace)\b", direction, re.I) else "overlay"}
    if system.startswith("You are a senior film editor planning"):
        return plan(context(content), json.dumps(body.get("response_format", {})))
    if system.startswith("You are the senior editor checking"):
        return {"verdict": "pass", "finding": "The cut matches the brief.", "corrections": []}
    return {"kind": "blocked", "reason": "The stand-in model only plans."}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.send(200, {"data": [{"id": "fixture"}]})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        log = os.environ.get("MOCK_LOG")
        if log:
            with open(log, "a", encoding="utf-8") as f:
                f.write(json.dumps({"system": str(body["messages"][0]["content"])[:80], "user": str(body["messages"][1]["content"])[:400]}) + "\n")
        self.send(200, {"choices": [{"message": {"content": json.dumps(answer(body))}}]})

    def send(self, code, value):
        data = json.dumps(value).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
