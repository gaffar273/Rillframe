"""A stand-in for DaVinci Resolve's scripting objects, enough to exercise the bridge.

It models the documented behaviour the bridge relies on; it is not Resolve. Usage:
    python3 fake_resolve.py "<path to Rillframe Bridge.py>" <transfer folder>
Set FAKE_END_EXCLUSIVE=1 to make AppendToTimeline treat endFrame as one past the last frame.
FAKE_PROJECTS=a,b starts with those projects already saved, each with a "Main" timeline.
FAKE_EDITION=free-linux offers what the free Linux version encodes (no H.264, HEVC or AAC);
FAKE_EDITION=no-render removes the render calls altogether. A render whose name contains
"fail" ends as Failed. FAKE_RENDER_SECONDS sets how long a render takes (default 0.5); FAKE_IDLE how many idle
seconds pass before the stand-in quits (default 30).
"""
import importlib.util
import itertools
import os
import sys
import time

EDITION = os.environ.get("FAKE_EDITION", "studio")

IDS = itertools.count(1)


class Media:
    def __init__(self, path):
        self.name = os.path.basename(path)
        self.props = {"FPS": "24.0", "Frames": "240", "Type": "Video + Audio", "File Path": path}
        self.id = "m%d" % next(IDS)

    def GetName(self):
        return self.name

    def GetUniqueId(self):
        return self.id

    def GetClipProperty(self, key):
        return self.props.get(key, "")


class Item:
    def __init__(self, media, start, frames, left, name=None):
        self.media, self.start, self.frames, self.left = media, start, frames, left
        self.name = name or media.GetName()
        self.text = None
        self.id = "c%d" % next(IDS)
        self.props = {}
        self.cdl = None
        self.color = ""

    def GetName(self):
        return self.name

    def GetUniqueId(self):
        return self.id

    def GetStart(self):
        return self.start

    def GetEnd(self):
        return self.start + self.frames

    def GetDuration(self):
        return self.frames

    def GetLeftOffset(self):
        return self.left

    def GetMediaPoolItem(self):
        return self.media

    def SetProperty(self, key, value):
        self.props[key] = value
        return True

    def GetProperty(self, key):
        return self.props.get(key)

    def SetCDL(self, grade):
        self.cdl = grade
        return True

    def SetClipColor(self, color):
        self.color = color
        return bool(color)

    def GetFusionCompByIndex(self, index):
        item = self

        class Tool:
            def SetInput(self, key, value):
                item.text = value

            def GetInput(self, key):
                return item.text

        class Comp:
            def GetToolList(self, selected, kind):
                return {1: Tool()}

        return Comp()


class Timeline:
    def __init__(self, name):
        self.name = name
        self.tracks = {"video": [[]], "audio": [[]], "subtitle": []}
        self.markers = {}
        self.start = 86400
        self.enabled = {}
        self.timecode = "01:00:00:00"

    def GetName(self):
        return self.name

    def GetSetting(self, key):
        return {"timelineFrameRate": "24.0", "timelineResolutionWidth": "1920",
                "timelineResolutionHeight": "1080"}.get(key, "")

    def GetStartFrame(self):
        return self.start

    def GetEndFrame(self):
        ends = [i.GetEnd() for lanes in self.tracks.values() for lane in lanes for i in lane]
        return max(ends) if ends else self.start

    def GetTrackCount(self, kind):
        return len(self.tracks[kind])

    def AddTrack(self, kind):
        self.tracks[kind].append([])
        return True

    def GetItemListInTrack(self, kind, index):
        return sorted(self.tracks[kind][index - 1], key=lambda i: i.start)

    def DeleteClips(self, items, ripple=False):
        for lanes in self.tracks.values():
            for lane in lanes:
                for item in [i for i in lane if i in items]:
                    lane.remove(item)
                    if ripple:
                        for later in lane:
                            if later.start >= item.GetEnd():
                                later.start -= item.frames
        return True

    def GetMarkers(self):
        return dict(self.markers)

    def AddMarker(self, frame, color, name, note, duration, custom):
        if frame in self.markers:
            return False
        self.markers[frame] = {"color": color, "name": name, "note": note, "duration": duration}
        return True

    def DeleteMarkerAtFrame(self, frame):
        return self.markers.pop(frame, None) is not None

    def SetCurrentTimecode(self, code):
        self.timecode = code
        return True

    def InsertFusionTitleIntoTimeline(self, name):
        hours, minutes, seconds, frames = (int(part) for part in self.timecode.split(":"))
        start = ((hours * 60 + minutes) * 60 + seconds) * 24 + frames
        while len(self.tracks["video"]) < 2:
            self.tracks["video"].append([])
        item = Item(None, start, 120, 0, name)
        self.tracks["video"][1].append(item)
        return item

    def Export(self, path, kind, subtype=None):
        with open(path, "w", encoding="utf-8") as out:
            out.write("<xmeml version=\"4\"><sequence><name>%s</name></sequence></xmeml>" % self.name)
        return True

    def DetectSceneCuts(self):
        return True

    def GetTrackName(self, kind, index):
        return "%s %d" % (kind.capitalize(), index)

    def GetIsTrackEnabled(self, kind, index):
        return self.enabled.get((kind, index), True)

    def GetIsTrackLocked(self, kind, index):
        return False

    def SetTrackEnable(self, kind, index, on):
        self.enabled[(kind, index)] = bool(on)
        return True

    def SetTrackLock(self, kind, index, on):
        return True

    def SetTrackName(self, kind, index, name):
        return True


class Folder:
    def __init__(self):
        self.clips = []

    def GetClipList(self):
        return list(self.clips)

    def GetSubFolderList(self):
        return []


class MediaPool:
    def __init__(self, project):
        self.project, self.root = project, Folder()

    def GetRootFolder(self):
        return self.root

    def ImportMedia(self, paths):
        made = [Media(p) for p in paths]
        self.root.clips.extend(made)
        return made

    def CreateEmptyTimeline(self, name):
        if any(t.name == name for t in self.project.timelines):
            return None
        timeline = Timeline(name)
        self.project.timelines.append(timeline)
        return timeline

    def AppendToTimeline(self, infos):
        timeline, made = self.project.current, []
        for info in infos:
            frames = info["endFrame"] - info["startFrame"]
            if not os.environ.get("FAKE_END_EXCLUSIVE"):
                frames += 1
            kind = "video" if info["mediaType"] == 1 else "audio"
            lane = timeline.tracks[kind][info["trackIndex"] - 1]
            start = info["recordFrame"]
            total = int(float(info["mediaPoolItem"].GetClipProperty("Frames")))
            busy = any(i.start < start + frames and start < i.GetEnd() for i in lane)
            if frames < 1 or info["startFrame"] < 0 or info["startFrame"] + frames > total + 1 or busy:
                made.append(None)
                continue
            item = Item(info["mediaPoolItem"], start, frames, info["startFrame"])
            lane.append(item)
            made.append(item)
        return made

    def ImportTimelineFromFile(self, path, options):
        timeline = Timeline(os.path.splitext(os.path.basename(path))[0])
        self.project.timelines.append(timeline)
        return timeline


FORMATS = {"QuickTime": "mov", "MP4": "mp4", "MXF OP1A": "mxf_op1a"}
CODECS = {
    "studio": {
        "mp4": {"H.264": "H264", "H.264 NVIDIA": "H264_NVIDIA", "H.265": "H265"},
        "mov": {"Apple ProRes 422 HQ": "ProRes422HQ", "DNxHR HQX": "DNxHR_HQX", "DNxHR 444": "DNxHR_444", "H.264": "H264"},
        "mxf_op1a": {"DNxHR HQX": "DNxHR_HQX"},
    },
    "free-linux": {
        "mov": {"DNxHR HQX": "DNxHR_HQX", "DNxHR 444": "DNxHR_444", "DNxHR SQ": "DNxHR_SQ"},
        "mxf_op1a": {"DNxHR HQX": "DNxHR_HQX"},
    },
}


class Project:
    def __init__(self, name="Stand-in project"):
        self.name = name
        self.timelines, self.current = [], None
        self.pool = MediaPool(self)
        self.settings, self.format, self.jobs, self.saves = {}, ("mov", "DNxHR_HQX"), {}, 0
        self.rendering = None

    def GetName(self):
        return self.name

    def GetMediaPool(self):
        return self.pool

    def GetCurrentTimeline(self):
        return self.current

    def SetCurrentTimeline(self, timeline):
        self.current = timeline
        return True

    def GetTimelineCount(self):
        return len(self.timelines)

    def GetTimelineByIndex(self, index):
        return self.timelines[index - 1]

    def ExportCurrentFrameAsStill(self, path):
        import struct
        import zlib

        def chunk(kind, data):
            return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

        rows = b"".join(b"\x00" + bytes([70, 60 + y % 40, 50]) * 64 for y in range(36))  # a real 64x36 image
        with open(path, "wb") as out:
            out.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 64, 36, 8, 2, 0, 0, 0))
                      + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))
        return True

    def GetRenderPresetList(self):
        return ["H.264 Master", "YouTube - 2160p"]

    def IsRenderingInProgress(self):
        self.advance()
        return self.rendering is not None

    def GetRenderJobList(self):
        return [dict(job["row"]) for job in self.jobs.values()]

    def advance(self):
        job = self.jobs.get(self.rendering)
        if not job:
            self.rendering = None
            return
        span = float(os.environ.get("FAKE_RENDER_SECONDS", "0.5"))
        done = min(1.0, (time.time() - job["started"]) / span)
        job["percent"] = int(done * 100)
        if "fail" in job["row"]["OutputFilename"] and done >= 0.5:
            job["status"], job["error"] = "Failed", "Encoder initialisation failed"
            self.rendering = None
        elif done >= 1.0:
            job["status"] = "Complete"
            with open(os.path.join(job["row"]["TargetDir"], job["row"]["OutputFilename"]), "wb") as out:
                out.write(b"rendered by the stand-in " * 64)
            self.rendering = None

    def GetRenderJobStatus(self, job_id):
        self.advance()
        job = self.jobs[job_id]
        status = {"JobStatus": job["status"], "CompletionPercentage": job["percent"]}
        if job.get("error"):
            status["Error"] = job["error"]
        return status

    def DeleteRenderJob(self, job_id):
        return self.jobs.pop(job_id, None) is not None

    def StopRendering(self):
        job = self.jobs.get(self.rendering)
        if job:
            job["status"] = "Cancelled"
        self.rendering = None


def render_calls():
    def GetRenderFormats(self):
        return {label: ext for label, ext in FORMATS.items() if ext in CODECS[EDITION]}

    def GetRenderCodecs(self, extension):
        return dict(CODECS[EDITION].get(extension, {}))

    def GetCurrentRenderFormatAndCodec(self):
        return {"format": self.format[0], "codec": self.format[1]}

    def SetCurrentRenderFormatAndCodec(self, extension, codec):
        if codec not in CODECS[EDITION].get(extension, {}).values():
            return False
        self.format = (extension, codec)
        return True

    def SetRenderSettings(self, settings):
        if "FrameRate" in settings and abs(float(settings["FrameRate"]) - 24.0) > 0.01:
            return False  # Resolve renders at the timeline's rate
        if "AudioCodec" in settings and EDITION == "free-linux" and settings["AudioCodec"] == "aac":
            return False
        self.settings.update(settings)
        return True

    def AddRenderJob(self):
        if not self.current or "TargetDir" not in self.settings:
            return ""
        job_id = "job%d" % next(IDS)
        self.jobs[job_id] = {
            "status": "Ready",
            "percent": 0,
            "row": {
                "JobId": job_id,
                "TimelineName": self.current.GetName(),
                "TargetDir": self.settings["TargetDir"],
                "OutputFilename": "%s.%s" % (self.settings.get("CustomName", "render"), self.format[0]),
                "VideoCodec": self.format[1],
                "AudioCodec": self.settings.get("AudioCodec", "LinearPCM"),
                "FormatWidth": self.settings.get("FormatWidth", 1920),
                "FormatHeight": self.settings.get("FormatHeight", 1080),
                "FrameRate": self.settings.get("FrameRate", 24.0),
                "MarkIn": self.settings.get("MarkIn"),
                "MarkOut": self.settings.get("MarkOut"),
                "ExportAlpha": self.settings.get("ExportAlpha", False),
                "VideoQuality": self.settings.get("VideoQuality", 0),
                "EnabledVideoTracks": [i for i in range(1, self.current.GetTrackCount("video") + 1)
                                       if self.current.GetIsTrackEnabled("video", i)],
            },
        }
        return job_id

    def StartRendering(self, jobs, interactive=False):
        self.rendering = jobs[0]
        self.jobs[jobs[0]].update(status="Rendering", started=time.time())
        return True

    return locals()


if EDITION != "no-render":
    for _name, _call in render_calls().items():
        setattr(Project, _name, _call)


class Manager:
    def __init__(self):
        self.projects = {}
        # Resolve keeps its projects between runs; FAKE_PROJECTS names ones that already exist.
        for name in filter(None, os.environ.get("FAKE_PROJECTS", "").split(",")):
            project = self.CreateProject(name)
            media = project.pool.ImportMedia(["/footage/gate.mov"])[0]
            project.current = project.pool.CreateEmptyTimeline("Main")
            project.current.tracks["video"][0].append(Item(media, project.current.start, 144, 0))
        self.project = self.CreateProject("Stand-in project")

    def GetCurrentProject(self):
        return self.project

    def CreateProject(self, name):
        if name in self.projects:
            return None
        self.project = self.projects[name] = Project(name)
        return self.project

    def LoadProject(self, name):
        if name not in self.projects:
            return None
        self.project = self.projects[name]
        return self.project

    def SaveProject(self):
        self.project.saves += 1
        return True


class Resolve:
    EXPORT_FCP_7_XML, EXPORT_NONE = 3, 0

    def __init__(self):
        self.manager, self.page = Manager(), "edit"

    def GetProjectManager(self):
        return self.manager

    def OpenPage(self, name):
        self.page = name
        return True

    def GetProductName(self):
        return "DaVinci Resolve Studio" if EDITION == "studio" else "DaVinci Resolve"

    def GetVersionString(self):
        return "20.2.1.6"


if __name__ == "__main__":
    spec = importlib.util.spec_from_file_location("rillframe_bridge", sys.argv[1])
    bridge = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(bridge)
    bridge.serve(Resolve(), sys.argv[2], idle_exit=float(os.environ.get("FAKE_IDLE", "30")), poll=0.02)
