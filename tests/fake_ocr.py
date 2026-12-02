#!/usr/bin/env python3
"""A stand-in for an OCR program, for tests only. It has Tesseract's command line
(`fake_ocr.py <image> stdout ...`) and genuinely reads the pixels of the image it is given.

It recognises the closed vocabulary of the test fixtures: FAKE_OCR_REFS names a folder of
reference frames, one per word (WORD.png), rendered by FilmCraft the same way the fixtures were.
The image is compared with every reference by normalised cross-correlation, and the best word is
printed if it matches clearly; otherwise nothing is printed. It is never told which word an edit
expects, so it can tell an engine that a source shows something else.
"""
import os
import subprocess
import sys
from pathlib import Path

W, H = 96, 54


def gray(path):
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", str(path), "-vf", f"scale={W}:{H}:flags=area,format=gray", "-f", "rawvideo", "-"],
        check=True, capture_output=True,
    ).stdout
    return list(raw[: W * H])


def ncc(a, b):
    ma, mb = sum(a) / len(a), sum(b) / len(b)
    da = [x - ma for x in a]
    db = [y - mb for y in b]
    num = sum(x * y for x, y in zip(da, db))
    den = (sum(x * x for x in da) * sum(y * y for y in db)) ** 0.5
    return num / den if den else 0.0


def main():
    image = gray(sys.argv[1])
    scores = sorted(((ncc(image, gray(ref)), ref.stem) for ref in Path(os.environ["FAKE_OCR_REFS"]).glob("*.png")), reverse=True)
    if os.environ.get("FAKE_OCR_DEBUG"):
        print(scores, file=sys.stderr)
    if scores and scores[0][0] > 0.8 and (len(scores) == 1 or scores[0][0] - scores[1][0] > 0.15):
        print(scores[0][1].replace("_", " "))


if __name__ == "__main__":
    main()
