"""Lets Rillframe's agent operate the open Resolve project.

Start it from Workspace > Scripts > Rillframe Bridge and leave it running. Rillframe drops
requests in its transfer folder; this script carries them out in the active project and
writes back what happened. Delete the "bridge.json" file or close Resolve to stop it.
"""
import json
import os
import time
import traceback
from pathlib import Path

VERSION = 1
TRANSFORMS = (
    "Pan Tilt ZoomX ZoomY ZoomGang RotationAngle AnchorPointX AnchorPointY Pitch Yaw FlipX FlipY "
    "CropLeft CropRight CropTop CropBottom CropSoftness CropRetain CompositeMode Opacity "
    "Distortion RetimeProcess MotionEstimation Scaling ResizeFilter DynamicZoomEase"
).split()
MARKER_COLORS = (
    "Blue Cyan Green Yellow Red Pink Purple Fuchsia Rose Lavender Sky Mint Lemon Sand Cocoa Cream"
).split()


class Problem(Exception):
    """Something the editor or the agent can act on, reported without a traceback."""


def transfer_dir():
    override = os.environ.get("CUTLINE_RESOLVE_DIR")
    if override:
        return Path(override)
    local = os.environ.get("LOCALAPPDATA")
    xdg = os.environ.get("XDG_DATA_HOME")
    base = Path(local) if local else Path(xdg) if xdg and os.path.isabs(xdg) else Path.home() / ".local" / "share"
    return base / "Cutline" / "Resolve"


def write_json(path, value, *, existing=False):
    scratch = path.with_name(path.name + ".tmp")
    scratch.write_text(json.dumps(value), encoding="utf-8")
    try:
        for attempt in range(20):
            if existing and not path.exists():
                return False
            try:
                os.replace(scratch, path)
                return True
            except PermissionError:
                if attempt == 19:
                    raise
                # Windows can briefly deny replacement while another process reads the file.
                time.sleep(0.01)
    finally:
        try:
            scratch.unlink()
        except FileNotFoundError:
            pass


def number(value, fallback=0.0):
    try:
        return float(value)
    except (TypeError, ValueError):
        return fallback


def uid(thing, fallback):
    getter = getattr(thing, "GetUniqueId", None)
    try:
        found = getter() if getter else None
    except Exception:
        found = None
    return str(found or fallback)


class Bridge:
    def __init__(self, resolve):
        self.resolve = resolve
        # Whether AppendToTimeline counts endFrame as part of the clip differs between
        # Resolve versions, so it is measured on the first placement and remembered.
        self.end_adjust = None

    # -- where things are ---------------------------------------------------------------
    def project(self):
        manager = self.resolve.GetProjectManager()
        project = manager.GetCurrentProject() if manager else None
        if not project:
            raise Problem("Open a project in Resolve first.")
        return project

    def timeline(self):
        timeline = self.project().GetCurrentTimeline()
        if not timeline:
            raise Problem("The Resolve project has no timeline. Use new_timeline first.")
        return timeline

    def fps(self, timeline):
        return number(timeline.GetSetting("timelineFrameRate"), 24.0) or 24.0

    def frame(self, timeline, seconds):
        seconds = number(seconds, -1)
        if seconds < 0 or seconds > 864000:
            raise Problem("Times are seconds from the start of the timeline.")
        return int(timeline.GetStartFrame()) + int(round(seconds * self.fps(timeline)))

    def seconds(self, timeline, frame):
        return round((int(frame) - int(timeline.GetStartFrame())) / self.fps(timeline), 4)

    def media(self):
        found = []

        def walk(folder):
            for clip in folder.GetClipList() or []:
                found.append(clip)
            for child in folder.GetSubFolderList() or []:
                walk(child)

        walk(self.project().GetMediaPool().GetRootFolder())
        return found

    def media_info(self, clip):
        rate = number(clip.GetClipProperty("FPS"), 0.0)
        frames = number(clip.GetClipProperty("Frames"), 0.0)
        name = clip.GetName()
        return {
            "id": uid(clip, name),
            "name": name,
            "type": clip.GetClipProperty("Type") or "",
            "duration": round(frames / rate, 4) if rate else 0.0,
            "fps": rate,
        }

    def find_media(self, wanted):
        wanted = str(wanted)
        for clip in self.media():
            if wanted in (uid(clip, clip.GetName()), clip.GetName()):
                return clip
        raise Problem("Unknown media %s. Use an id or name from media." % wanted)

    def items(self, timeline):
        """Every clip on the timeline as (kind, track index, item)."""
        rows = []
        for kind in ("video", "audio"):
            for index in range(1, int(timeline.GetTrackCount(kind)) + 1):
                for item in timeline.GetItemListInTrack(kind, index) or []:
                    rows.append((kind, index, item))
        return rows

    def item_id(self, kind, index, item):
        return uid(item, "%s%d@%d" % (kind[0].upper(), index, int(item.GetStart())))

    def find_item(self, timeline, wanted):
        wanted = str(wanted)
        for kind, index, item in self.items(timeline):
            if self.item_id(kind, index, item) == wanted:
                return kind, index, item
        raise Problem("Unknown clip %s. Use a clip id from clips." % wanted)

    def track(self, name, fallback="V1"):
        name = str(name or fallback).upper()
        if len(name) < 2 or name[0] not in "VA" or not name[1:].isdigit() or int(name[1:]) < 1:
            raise Problem("Use a track such as V1 or A2.")
        return ("video" if name[0] == "V" else "audio"), int(name[1:])

    # -- reading ------------------------------------------------------------------------
    def inspect(self, _op=None):
        project = self.project()
        timeline = project.GetCurrentTimeline()
        view = {
            "project": project.GetName(),
            "timeline": timeline.GetName() if timeline else None,
            "media": [self.media_info(c) for c in self.media()],
            "clips": [],
            "markers": [],
            "tracks": {"video": 0, "audio": 0},
            "fps": 0.0,
            "duration": 0.0,
        }
        if not timeline:
            return view
        rate = self.fps(timeline)
        view["fps"] = rate
        view["tracks"] = {k: int(timeline.GetTrackCount(k)) for k in ("video", "audio")}
        view["duration"] = self.seconds(timeline, timeline.GetEndFrame())
        for kind, index, item in self.items(timeline):
            source = item.GetMediaPoolItem()
            view["clips"].append(
                {
                    "id": self.item_id(kind, index, item),
                    "name": item.GetName(),
                    "track": "%s%d" % (kind[0].upper(), index),
                    "start": self.seconds(timeline, item.GetStart()),
                    "end": self.seconds(timeline, item.GetEnd()),
                    "sourceIn": round(number(item.GetLeftOffset()) / rate, 4),
                    "media": uid(source, source.GetName()) if source else None,
                }
            )
        for frame, marker in sorted((timeline.GetMarkers() or {}).items()):
            view["markers"].append(
                {
                    "at": round(number(frame) / rate, 4),
                    "text": marker.get("name", ""),
                    "note": marker.get("note", ""),
                    "color": marker.get("color", ""),
                }
            )
        return view

    # -- building blocks ----------------------------------------------------------------
    def append(self, timeline, source, kind, index, record, source_start, frames):
        """Put `frames` frames of `source` on one track at timeline frame `record`."""
        if frames < 1:
            raise Problem("That would leave a clip with no frames.")
        pool = self.project().GetMediaPool()
        while int(timeline.GetTrackCount(kind)) < index:
            if not timeline.AddTrack(kind):
                raise Problem("Resolve could not add track %s%d." % (kind[0].upper(), index))
        for adjust in ([self.end_adjust] if self.end_adjust is not None else [0, 1, -1]):
            made = pool.AppendToTimeline(
                [
                    {
                        "mediaPoolItem": source,
                        "startFrame": int(source_start),
                        "endFrame": int(source_start + frames - 1 + adjust),
                        "trackIndex": int(index),
                        "recordFrame": int(record),
                        "mediaType": 1 if kind == "video" else 2,
                    }
                ]
            )
            made = [m for m in (made or []) if m]
            if not made:
                raise Problem(
                    "Resolve refused to place %s on %s%d. Check that the range is inside the "
                    "source and the track is free there." % (source.GetName(), kind[0].upper(), index)
                )
            if int(made[0].GetDuration()) == int(frames):
                self.end_adjust = adjust
                return made[0]
            timeline.DeleteClips(made, False)
        raise Problem("Resolve placed a different length than requested.")

    def group(self, timeline, wanted):
        """A clip together with the picture or sound linked to it."""
        kind, index, item = self.find_item(timeline, wanted)
        rows = [(kind, index, item)]
        linked = getattr(item, "GetLinkedItems", None)
        partners = (linked() or []) if linked else []
        if partners:
            keys = {(int(p.GetStart()), p.GetName()) for p in partners}
            for other in self.items(timeline):
                if other[2] is not item and (int(other[2].GetStart()), other[2].GetName()) in keys:
                    if other[0] != kind:
                        rows.append(other)
        return rows

    def shape(self, timeline, kind, index, item):
        source = item.GetMediaPoolItem()
        if not source:
            raise Problem(
                "%s is a generated clip; it cannot be recut. Remove it and create it again." % item.GetName()
            )
        rate = self.fps(timeline)
        source_rate = number(source.GetClipProperty("FPS"), rate) or rate
        return {
            "kind": kind,
            "index": index,
            "source": source,
            "record": int(item.GetStart()),
            "frames": int(item.GetDuration()),
            "source_start": int(round(number(item.GetLeftOffset()) * source_rate / rate)),
            "scale": source_rate / rate,
        }

    def rebuild(self, timeline, rows, change):
        """Resolve's scripting cannot trim or move a clip, so the clip is replaced by new
        pieces cut from the same source. Grades and effects on the old clip are not kept."""
        shapes = [self.shape(timeline, *row) for row in rows]
        pieces = []
        for shape in shapes:
            pieces.extend(change(shape))
        if not timeline.DeleteClips([row[2] for row in rows], False):
            raise Problem("Resolve could not remove the clip being recut.")
        made = []
        for piece in pieces:
            item = self.append(
                timeline,
                piece["source"],
                piece["kind"],
                piece["index"],
                piece["record"],
                piece["source_start"],
                piece["frames"],
            )
            made.append(self.item_id(piece["kind"], piece["index"], item))
        return {"clips": made, "note": "Recut from source; grades and effects on the old clip were not kept."}

    # -- operations ---------------------------------------------------------------------
    def new_timeline(self, op):
        name = str(op.get("name") or "").strip()
        if not name:
            raise Problem("Give the new timeline a name.")
        timeline = self.project().GetMediaPool().CreateEmptyTimeline(name)
        if not timeline:
            raise Problem("Resolve could not create a timeline named %s (the name may be taken)." % name)
        self.project().SetCurrentTimeline(timeline)
        return {"timeline": timeline.GetName()}

    def place(self, op):
        timeline = self.timeline()
        source = self.find_media(op.get("media"))
        info = self.media_info(source)
        rate = self.fps(timeline)
        source_rate = info["fps"] or rate
        start = number(op.get("source"), 0.0)
        length = op.get("duration")
        length = number(length) if length is not None else info["duration"] - start
        if length <= 0 or (info["duration"] and start + length > info["duration"] + 0.5 / rate):
            raise Problem("That range is outside %s (%.2fs long)." % (info["name"], info["duration"]))
        kind, index = self.track(op.get("track"))
        frames = int(round(length * rate))
        made = []
        kinds = [(kind, index)]
        if kind == "video" and op.get("audio", True) and "Audio" in (info["type"] or "Video + Audio"):
            kinds.append(("audio", index))
        for each_kind, each_index in kinds:
            item = self.append(
                timeline,
                source,
                each_kind,
                each_index,
                self.frame(timeline, op.get("at", 0)),
                int(round(start * source_rate)),
                frames,
            )
            made.append(self.item_id(each_kind, each_index, item))
        return {"clips": made}

    def remove(self, op):
        timeline = self.timeline()
        rows = self.group(timeline, op.get("clip"))
        if not timeline.DeleteClips([row[2] for row in rows], bool(op.get("ripple", False))):
            raise Problem("Resolve could not remove that clip.")
        return {"removed": len(rows)}

    def trim(self, op):
        timeline = self.timeline()
        edge = op.get("edge")
        delta = int(round(number(op.get("seconds")) * self.fps(timeline)))
        if edge not in ("in", "out") or delta == 0:
            raise Problem("Trim needs edge in or out and a non-zero number of seconds.")

        def change(shape):
            piece = dict(shape)
            if edge == "in":
                piece["record"] += delta
                piece["frames"] -= delta
                piece["source_start"] += int(round(delta * shape["scale"]))
            else:
                piece["frames"] += delta
            if piece["source_start"] < 0:
                raise Problem("There is no more source before the start of that clip.")
            return [piece]

        return self.rebuild(timeline, self.group(timeline, op.get("clip")), change)

    def split(self, op):
        timeline = self.timeline()
        cut = self.frame(timeline, op.get("at"))
        if op.get("clip") is not None:
            rows = self.group(timeline, op.get("clip"))
        else:
            rows = self.items(timeline)
        rows = [r for r in rows if int(r[2].GetStart()) < cut < int(r[2].GetEnd())]
        if not rows:
            raise Problem("No clip crosses that time.")

        def change(shape):
            first = dict(shape, frames=cut - shape["record"])
            second = dict(
                shape,
                record=cut,
                frames=shape["frames"] - first["frames"],
                source_start=shape["source_start"] + int(round(first["frames"] * shape["scale"])),
            )
            return [first, second]

        return self.rebuild(timeline, rows, change)

    def move(self, op):
        timeline = self.timeline()
        rows = self.group(timeline, op.get("clip"))
        target = self.frame(timeline, op.get("at"))
        shift = target - int(rows[0][2].GetStart())
        lane = self.track(op.get("track"), "%s%d" % (rows[0][0][0].upper(), rows[0][1]))

        def change(shape):
            piece = dict(shape, record=shape["record"] + shift)
            if shape["kind"] == lane[0]:
                piece["index"] = lane[1]
            return [piece]

        return self.rebuild(timeline, rows, change)

    def marker(self, op):
        timeline = self.timeline()
        color = str(op.get("color") or "Blue").capitalize()
        if color not in MARKER_COLORS:
            raise Problem("Marker colors: " + ", ".join(MARKER_COLORS))
        offset = self.frame(timeline, op.get("at", 0)) - int(timeline.GetStartFrame())
        text = str(op.get("text") or "").strip()
        if not text:
            raise Problem("Give the marker a name.")
        if not timeline.AddMarker(offset, color, text, str(op.get("note") or ""), 1, ""):
            raise Problem("Resolve could not add that marker (one may already be there).")
        return {"at": round(offset / self.fps(timeline), 4)}

    def remove_marker(self, op):
        timeline = self.timeline()
        offset = self.frame(timeline, op.get("at", 0)) - int(timeline.GetStartFrame())
        if not timeline.DeleteMarkerAtFrame(offset):
            raise Problem("There is no marker at that time.")
        return {}

    def property(self, op):
        timeline = self.timeline()
        _, _, item = self.find_item(timeline, op.get("clip"))
        name = str(op.get("name"))
        if name not in TRANSFORMS:
            raise Problem("Clip properties: " + ", ".join(TRANSFORMS))
        if not item.SetProperty(name, op.get("value")):
            raise Problem("Resolve did not accept %s = %s." % (name, op.get("value")))
        return {name: item.GetProperty(name)}

    def cdl(self, op):
        timeline = self.timeline()
        kind, _, item = self.find_item(timeline, op.get("clip"))
        if kind != "video":
            raise Problem("Colour needs a video clip.")

        def triple(key, fallback):
            value = op.get(key)
            if value is None:
                return fallback
            if not isinstance(value, (list, tuple)) or len(value) != 3:
                raise Problem("%s needs three numbers: red, green, blue." % key)
            return " ".join("%.4f" % number(v) for v in value)

        grade = {
            "NodeIndex": str(int(number(op.get("node"), 1))),
            "Slope": triple("slope", "1 1 1"),
            "Offset": triple("offset", "0 0 0"),
            "Power": triple("power", "1 1 1"),
            "Saturation": "%.4f" % number(op.get("saturation"), 1.0),
        }
        if not item.SetCDL(grade):
            raise Problem("Resolve did not accept that grade.")
        return grade

    def clip_color(self, op):
        _, _, item = self.find_item(self.timeline(), op.get("clip"))
        if not item.SetClipColor(str(op.get("color") or "")):
            raise Problem("Resolve did not accept that clip colour.")
        return {}

    def add_track(self, op):
        kind = op.get("kind")
        if kind not in ("video", "audio", "subtitle"):
            raise Problem("Track kind is video, audio or subtitle.")
        timeline = self.timeline()
        if not timeline.AddTrack(kind):
            raise Problem("Resolve could not add the track.")
        return {"count": int(timeline.GetTrackCount(kind))}

    def track_state(self, op):
        timeline = self.timeline()
        kind, index = self.track(op.get("track"))
        if index > int(timeline.GetTrackCount(kind)):
            raise Problem("That track does not exist.")
        if op.get("enabled") is not None:
            timeline.SetTrackEnable(kind, index, bool(op["enabled"]))
        if op.get("locked") is not None:
            timeline.SetTrackLock(kind, index, bool(op["locked"]))
        if op.get("name"):
            timeline.SetTrackName(kind, index, str(op["name"]))
        return {
            "name": timeline.GetTrackName(kind, index),
            "enabled": bool(timeline.GetIsTrackEnabled(kind, index)),
            "locked": bool(timeline.GetIsTrackLocked(kind, index)),
        }

    def timecode(self, timeline, frame):
        rate = int(round(self.fps(timeline)))
        frame = int(frame)
        return "%02d:%02d:%02d:%02d" % (
            frame // (rate * 3600),
            frame // (rate * 60) % 60,
            frame // rate % 60,
            frame % rate,
        )

    def playhead(self, op):
        timeline = self.timeline()
        code = self.timecode(timeline, self.frame(timeline, op.get("at", 0)))
        if not timeline.SetCurrentTimecode(code):
            raise Problem("Resolve could not move the playhead (it only moves on the Edit, Cut, Color, Fairlight and Deliver pages).")
        return {"timecode": code}

    def title(self, op):
        timeline = self.timeline()
        text = str(op.get("text") or "").strip()
        if not text:
            raise Problem("Give the title its text.")
        self.playhead(op)
        item = timeline.InsertFusionTitleIntoTimeline("Text+")
        if not item:
            raise Problem("Resolve could not insert a Text+ title at the playhead.")
        written = False
        try:
            comp = item.GetFusionCompByIndex(1)
            for tool in (comp.GetToolList(False, "TextPlus") or {}).values():
                tool.SetInput("StyledText", text)
                written = True
        except Exception:
            written = False
        return {"text": text if written else None, "note": None if written else "Title inserted; type its text in the Inspector."}

    def detect_cuts(self, _op):
        if not self.timeline().DetectSceneCuts():
            raise Problem("Resolve could not detect scene cuts on this timeline.")
        return {}

    def page(self, op):
        name = str(op.get("name") or "")
        if name not in ("media", "cut", "edit", "fusion", "color", "fairlight", "deliver"):
            raise Problem("Pages: media, cut, edit, fusion, color, fairlight, deliver.")
        self.resolve.OpenPage(name)
        return {}

    # Only Rillframe itself sends these two; the agent's own operations never carry files.
    def import_media(self, op):
        made = self.project().GetMediaPool().ImportMedia([str(p) for p in op.get("paths") or []])
        if not made:
            raise Problem("Resolve could not import those files.")
        return {"media": [self.media_info(m) for m in made]}

    def import_timeline(self, op):
        path = Path(str(op.get("path")))
        if path.suffix.lower() != ".xml" or not path.is_file():
            raise Problem("The prepared timeline is missing.")
        project = self.project()
        timeline = project.GetMediaPool().ImportTimelineFromFile(str(path), {"importSourceClips": True})
        if not timeline:
            raise Problem("Resolve could not import " + str(path))
        project.SetCurrentTimeline(timeline)
        self.resolve.OpenPage("edit")
        return {"timeline": timeline.GetName()}

    OPERATIONS = {
        "inspect": inspect,
        "new_timeline": new_timeline,
        "place": place,
        "remove": remove,
        "trim": trim,
        "split": split,
        "move": move,
        "marker": marker,
        "remove_marker": remove_marker,
        "property": property,
        "cdl": cdl,
        "clip_color": clip_color,
        "add_track": add_track,
        "track": track_state,
        "playhead": playhead,
        "title": title,
        "detect_cuts": detect_cuts,
        "page": page,
        "import_media": import_media,
        "import_timeline": import_timeline,
    }

    def handle(self, request):
        results = []
        for position, op in enumerate(request.get("ops") or []):
            action = self.OPERATIONS.get(op.get("op"))
            try:
                if not action:
                    raise Problem("Unknown operation %s." % op.get("op"))
                results.append(action(self, op))
            except Problem as problem:
                return {"ok": False, "error": str(problem), "failed": position, "results": results}
            except Exception as error:  # an API call this Resolve version lacks, or a bug here
                detail = traceback.format_exc(limit=3)
                return {
                    "ok": False,
                    "error": "%s failed inside Resolve: %s" % (op.get("op"), error),
                    "detail": detail,
                    "failed": position,
                    "results": results,
                }
        return {"ok": True, "results": results}


def serve(resolve, folder=None, idle_exit=None, poll=0.2):
    folder = Path(folder) if folder else transfer_dir()
    requests, replies = folder / "requests", folder / "replies"
    requests.mkdir(parents=True, exist_ok=True)
    replies.mkdir(parents=True, exist_ok=True)
    heartbeat = folder / "bridge.json"
    bridge = Bridge(resolve)
    write_json(heartbeat, {"pid": os.getpid(), "time": time.time(), "version": VERSION})
    print("Rillframe Bridge is running. Leave this open while Rillframe edits in Resolve.")
    last_work = time.time()
    next_heartbeat = time.monotonic() + 1
    while heartbeat.exists():
        if time.monotonic() >= next_heartbeat:
            if not write_json(heartbeat, {"pid": os.getpid(), "time": time.time(), "version": VERSION}, existing=True):
                break
            next_heartbeat = time.monotonic() + 1
        for path in sorted(requests.glob("*.json")):
            try:
                request = json.loads(path.read_text(encoding="utf-8"))
                reply = bridge.handle(request)
            except Exception as error:
                request, reply = {}, {"ok": False, "error": "Unreadable request: %s" % error}
            name = str(request.get("id") or path.stem)
            if name.isalnum():
                write_json(replies / (name + ".json"), reply)
            path.unlink()
            last_work = time.time()
        if idle_exit and time.time() - last_work > idle_exit:
            break
        time.sleep(poll)
    try:
        heartbeat.unlink()
    except OSError:
        pass
    print("Rillframe Bridge stopped.")


if __name__ == "__main__":
    serve(resolve)  # noqa: F821 - Resolve supplies `resolve` to scripts run from its menu
