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

VERSION = 2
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
            "width": 0,
            "height": 0,
            "timelines": self.timeline_names(project),
        }
        view.update(self.product())
        if not timeline:
            return view
        rate = self.fps(timeline)
        view["fps"] = rate
        view["width"] = int(number(timeline.GetSetting("timelineResolutionWidth")))
        view["height"] = int(number(timeline.GetSetting("timelineResolutionHeight")))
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
                    "generated": not source,
                    "text": None if source else self.title_text(item),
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


    # -- the application and its project ------------------------------------------------
    def product(self):
        """Which Resolve this is. Studio and the free version differ in what they can encode."""
        def ask(name, fallback):
            try:
                return getattr(self.resolve, name)() or fallback
            except Exception:
                return fallback

        name = str(ask("GetProductName", "DaVinci Resolve"))
        return {
            "product": name,
            "version": str(ask("GetVersionString", "")),
            "edition": "studio" if "studio" in name.lower() else "free",
            "bridge": VERSION,
        }

    def timeline_names(self, project):
        names = []
        try:
            for index in range(1, int(project.GetTimelineCount() or 0) + 1):
                timeline = project.GetTimelineByIndex(index)
                if timeline:
                    names.append(timeline.GetName())
        except Exception:
            pass
        return names

    def title_text(self, item):
        try:
            comp = item.GetFusionCompByIndex(1)
            for tool in (comp.GetToolList(False, "TextPlus") or {}).values():
                return str(tool.GetInput("StyledText") or "")
        except Exception:
            pass
        return None

    def open_project(self, op):
        """Make the named Resolve project current, creating it when asked."""
        name = str(op.get("name") or "").strip()
        if not name:
            raise Problem("Name the Resolve project.")
        manager = self.resolve.GetProjectManager()
        if not manager:
            raise Problem("Resolve's project manager is not available.")
        current = manager.GetCurrentProject()
        made = False
        if not current or current.GetName() != name:
            project = manager.LoadProject(name)
            if not project and op.get("create"):
                project = manager.CreateProject(name)
                made = bool(project)
            if not project:
                raise Problem(
                    "Resolve could not open the project %s. Save the project that is open, then open %s "
                    "from Resolve's Project Manager and try again." % (name, name)
                )
        project = self.project()
        wanted = op.get("timeline")
        if wanted and (not project.GetCurrentTimeline() or project.GetCurrentTimeline().GetName() != wanted):
            for index in range(1, int(project.GetTimelineCount() or 0) + 1):
                timeline = project.GetTimelineByIndex(index)
                if timeline and timeline.GetName() == wanted:
                    project.SetCurrentTimeline(timeline)
        return {"project": project.GetName(), "created": made}

    def save_project(self, _op):
        self.project()
        if not self.resolve.GetProjectManager().SaveProject():
            raise Problem("Resolve could not save the project. Save it with Ctrl+S in Resolve.")
        return {"saved": True}

    def still(self, op):
        """Write the frame at a time to an image file, for review outside Resolve."""
        self.playhead(op)
        path = str(op.get("path") or "")
        export = getattr(self.project(), "ExportCurrentFrameAsStill", None)
        if not path or not export or not export(path) or not os.path.isfile(path):
            raise Problem(
                "This Resolve cannot write a still from a script. Review the frame in Resolve's viewer."
            )
        return {"path": path}

    def export_timeline(self, op):
        path = str(op.get("path") or "")
        kind = getattr(self.resolve, "EXPORT_FCP_7_XML", None)
        if not path or kind is None:
            raise Problem("This Resolve cannot export timeline XML from a script. Use File > Export > Timeline.")
        timeline = self.timeline()
        none = getattr(self.resolve, "EXPORT_NONE", None)
        done = timeline.Export(path, kind, none) if none is not None else timeline.Export(path, kind)
        if not done or not os.path.isfile(path):
            raise Problem("Resolve could not export the timeline. Use File > Export > Timeline and choose FCP 7 XML.")
        return {"path": path, "timeline": timeline.GetName()}

    # -- Deliver ------------------------------------------------------------------------
    FAMILIES = {"h264": "H264", "hevc": "H265", "prores": "PRORES", "dnxhr": "DNXHR", "av1": "AV1"}
    HARDWARE = ("NVIDIA", "AMD", "INTEL", "QSV", "VAAPI", "NVENC")

    def render_api(self, project):
        missing = [
            name
            for name in ("GetRenderFormats", "GetRenderCodecs", "SetCurrentRenderFormatAndCodec",
                         "SetRenderSettings", "AddRenderJob", "StartRendering", "GetRenderJobStatus")
            if not hasattr(project, name)
        ]
        if missing:
            raise Problem("This Resolve does not offer render scripting (%s)." % ", ".join(missing))

    def codecs(self, project):
        """Every container Resolve offers here with the codecs it can encode into it."""
        found = {}
        for label, extension in (project.GetRenderFormats() or {}).items():
            rows = project.GetRenderCodecs(extension) or {}
            if rows:
                found[str(extension)] = {"label": str(label), "codecs": {str(k): str(v) for k, v in rows.items()}}
        return found

    def capabilities(self, _op):
        info = self.product()
        info["platform"] = os.name
        project = self.project()
        info["project"] = project.GetName()
        try:
            self.render_api(project)
            info["formats"] = self.codecs(project)
            info["render"] = bool(info["formats"])
        except Problem as problem:
            info["formats"], info["render"], info["renderProblem"] = {}, False, str(problem)
        try:
            info["presets"] = [str(p) for p in (project.GetRenderPresetList() or [])]
        except Exception:
            info["presets"] = []
        info["still"] = hasattr(project, "ExportCurrentFrameAsStill")
        info["timelineExport"] = hasattr(self.resolve, "EXPORT_FCP_7_XML")
        return info

    def pick_codec(self, project, op):
        """Choose the container and codec for a request and say what was substituted."""
        formats = self.codecs(project)
        if not formats:
            raise Problem("Resolve lists no render formats in this project.")
        notes = []
        exact = op.get("codec")
        if exact:
            for extension, row in formats.items():
                if exact in row["codecs"].values() and op.get("container") in (None, extension):
                    return extension, exact, notes
            raise Problem("Resolve does not offer the codec %s here." % exact)
        family = str(op.get("family") or "h264").lower()
        key = self.FAMILIES.get(family)
        if not key:
            raise Problem("Codec families: " + ", ".join(sorted(self.FAMILIES)))
        wanted = {"h264": ["mp4", "mov"], "hevc": ["mp4", "mov"], "av1": ["mp4"]}.get(family, ["mov", "mxf", "mxf_op1a"])
        if op.get("container"):
            wanted = [op["container"]] + [w for w in wanted if w != op["container"]]
        hardware = str(op.get("hardware") or "auto") != "off"
        profile = "".join(ch for ch in str(op.get("profile") or "").upper() if ch.isalnum())
        for extension in wanted:
            row = formats.get(extension)
            if not row:
                continue
            ranked = []
            for label, codec in row["codecs"].items():
                plain = "".join(ch for ch in (codec + label).upper() if ch.isalnum())
                if key not in plain:
                    continue
                accelerated = any(tag in plain for tag in self.HARDWARE)
                score = (2 if accelerated == hardware else 0) + (1 if profile and profile in plain else 0)
                ranked.append((score, label, codec, accelerated))
            if not ranked:
                continue
            ranked.sort(key=lambda r: -r[0])
            _, label, codec, accelerated = ranked[0]
            if extension != wanted[0]:
                notes.append("%s is not available in .%s here; using .%s." % (family, wanted[0], extension))
            if hardware and not accelerated and family in ("h264", "hevc", "av1"):
                notes.append("Resolve lists no separate hardware encoder for %s; %s was used." % (family, label))
            if not hardware and accelerated:
                notes.append("Only a hardware encoder is offered for %s; %s was used." % (family, label))
            if profile and profile not in "".join(ch for ch in (codec + label).upper() if ch.isalnum()):
                notes.append("The %s profile is not offered; %s was used." % (op.get("profile"), label))
            return extension, codec, notes
        offered = sorted({label for row in formats.values() for label in row["codecs"]})
        raise Problem(
            "This Resolve cannot encode %s. It offers: %s." % (family, ", ".join(offered) or "nothing")
        )

    def render_start(self, op):
        """Queue one Deliver job for the current timeline and start it. Returns at once."""
        project, timeline = self.project(), self.timeline()
        self.render_api(project)
        if project.IsRenderingInProgress():
            raise Problem("Resolve is already rendering. Wait for it to finish or stop it on the Deliver page.")
        folder, name = str(op.get("dir") or ""), str(op.get("name") or "")
        if not os.path.isdir(folder) or not name or os.sep in name:
            raise Problem("Choose an existing destination folder and a file name.")
        extension, codec, notes = self.pick_codec(project, op)
        if not project.SetCurrentRenderFormatAndCodec(extension, codec):
            raise Problem("Resolve refused the format .%s with codec %s." % (extension, codec))
        first, last = int(timeline.GetStartFrame()), int(timeline.GetEndFrame()) - 1
        if last < first:
            raise Problem("The Resolve timeline is empty.")
        groups = [{"TargetDir": folder, "CustomName": name}]
        if op.get("start") is not None or op.get("end") is not None:
            mark_in = self.frame(timeline, op.get("start") or 0)
            mark_out = min(last, self.frame(timeline, op["end"]) - 1) if op.get("end") is not None else last
            if mark_in > mark_out:
                raise Problem("The export range is empty.")
            groups.append({"SelectAllFrames": False, "MarkIn": mark_in, "MarkOut": mark_out})
        else:
            groups.append({"SelectAllFrames": True})
        audio = op.get("audio") is not False
        groups.append({"ExportVideo": not op.get("audioOnly"), "ExportAudio": audio})
        optional = []
        if op.get("width") and op.get("height"):
            optional.append(({"FormatWidth": int(op["width"]), "FormatHeight": int(op["height"])}, "frame size"))
        if op.get("fps"):
            optional.append(({"FrameRate": float(op["fps"])}, "frame rate"))
        if op.get("bitrateKbps"):
            optional.append(({"VideoQuality": int(op["bitrateKbps"])}, "bitrate"))
        elif op.get("quality"):
            optional.append(({"VideoQuality": str(op["quality"])}, "quality"))
        if op.get("alpha"):
            optional.append(({"ExportAlpha": True}, "alpha channel"))
        if audio:
            if op.get("audioCodec"):
                optional.append(({"AudioCodec": str(op["audioCodec"])}, "audio codec"))
            if op.get("audioBits"):
                optional.append(({"AudioBitDepth": int(op["audioBits"])}, "audio bit depth"))
            if op.get("audioRate"):
                optional.append(({"AudioSampleRate": int(op["audioRate"])}, "audio sample rate"))
        for group in groups:
            if not project.SetRenderSettings(group):
                raise Problem("Resolve refused the render settings %s." % ", ".join(sorted(group)))
        for group, label in optional:
            if not project.SetRenderSettings(group):
                notes.append("Resolve kept its own %s; the requested value was refused." % label)
        job = project.AddRenderJob()
        if not job:
            raise Problem("Resolve could not add the job to the render queue.")
        started = project.StartRendering([job], False)
        if started is False:
            project.DeleteRenderJob(job)
            raise Problem("Resolve could not start the render.")
        now = project.GetCurrentRenderFormatAndCodec() or {}
        return {
            "job": str(job),
            "container": str(now.get("format") or extension),
            "codec": str(now.get("codec") or codec),
            "path": self.job_path(project, job) or os.path.join(folder, name + "." + extension),
            "notes": notes,
            "timeline": timeline.GetName(),
        }

    def job_row(self, project, job):
        for row in project.GetRenderJobList() or []:
            if str(row.get("JobId")) == str(job):
                return row
        return None

    def job_path(self, project, job):
        row = self.job_row(project, job) or {}
        if row.get("TargetDir") and row.get("OutputFilename"):
            return os.path.join(str(row["TargetDir"]), str(row["OutputFilename"]))
        return None

    def render_status(self, op):
        project = self.project()
        job = str(op.get("job") or "")
        row = self.job_row(project, job)
        if row is None:
            raise Problem("That render job is no longer in Resolve's queue.")
        status = project.GetRenderJobStatus(job) or {}
        return {
            "status": str(status.get("JobStatus") or "").lower(),
            "percent": number(status.get("CompletionPercentage")),
            "remainingMs": number(status.get("EstimatedTimeRemainingInMs")),
            "error": str(status.get("Error") or ""),
            "path": self.job_path(project, job),
            "videoCodec": str(row.get("VideoCodec") or ""),
            "audioCodec": str(row.get("AudioCodec") or ""),
            "width": int(number(row.get("FormatWidth"))),
            "height": int(number(row.get("FormatHeight"))),
            "fps": number(row.get("FrameRate")),
        }

    def render_cancel(self, op):
        project = self.project()
        if project.IsRenderingInProgress():
            project.StopRendering()
        return {"stopped": True}

    def render_forget(self, op):
        self.project().DeleteRenderJob(str(op.get("job") or ""))
        return {}

    # -- handing a generated clip to another editor ---------------------------------------
    def isolate(self, op):
        """Leave only one clip's video track enabled, so a render shows that clip alone."""
        timeline = self.timeline()
        kind, index, item = self.find_item(timeline, op.get("clip"))
        if kind != "video":
            raise Problem("Only picture clips can be rendered on their own.")
        states = []
        for other in range(1, int(timeline.GetTrackCount("video")) + 1):
            states.append(bool(timeline.GetIsTrackEnabled("video", other)))
            timeline.SetTrackEnable("video", other, other == index)
        return {
            "tracks": states,
            "start": self.seconds(timeline, item.GetStart()),
            "end": self.seconds(timeline, item.GetEnd()),
        }

    def restore_tracks(self, op):
        timeline = self.timeline()
        for position, state in enumerate(op.get("tracks") or []):
            if position < int(timeline.GetTrackCount("video")):
                timeline.SetTrackEnable("video", position + 1, bool(state))
        return {}

    # Only Rillframe itself sends these; the agent's own operations never carry files.
    def import_media(self, op):
        paths = [str(p) for p in op.get("paths") or []]
        made = self.project().GetMediaPool().ImportMedia(paths)
        if not made:
            raise Problem(
                "Resolve could not import those files. The free version of Resolve for Linux cannot read "
                "H.264, HEVC or AAC; transcode to DNxHR or ProRes with PCM audio, or use Resolve Studio."
            )
        return {"media": [self.media_info(m) for m in made], "skipped": max(0, len(paths) - len(made))}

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
        "capabilities": capabilities,
        "open_project": open_project,
        "save_project": save_project,
        "still": still,
        "export_timeline": export_timeline,
        "render_start": render_start,
        "render_status": render_status,
        "render_cancel": render_cancel,
        "render_forget": render_forget,
        "isolate": isolate,
        "restore_tracks": restore_tracks,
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


def external():
    """Connect from outside Resolve. Only Resolve Studio with external scripting set to Local accepts this."""
    import sys

    roots = [
        os.environ.get("RESOLVE_SCRIPT_API"),
        "/opt/resolve/Developer/Scripting",
        "/Library/Application Support/Blackmagic Design/DaVinci Resolve/Developer/Scripting",
        os.path.join(os.environ.get("PROGRAMDATA", ""), "Blackmagic Design", "DaVinci Resolve", "Support", "Developer", "Scripting"),
    ]
    for root in roots:
        if root and os.path.isdir(os.path.join(root, "Modules")):
            sys.path.append(os.path.join(root, "Modules"))
    try:
        import DaVinciResolveScript as module  # noqa: N813
    except Exception:
        return None
    return module.scriptapp("Resolve")


if __name__ == "__main__":
    try:
        app = resolve  # noqa: F821 - Resolve supplies `resolve` to scripts run from its menu
    except NameError:
        app = external()
        if not app:
            raise SystemExit(3)
    serve(app)
