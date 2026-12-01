"""A stand-in for DaVinci Resolve's scripting objects, enough to exercise the bridge.

It models the documented behaviour the bridge relies on; it is not Resolve. Usage:
    python3 fake_resolve.py "<path to Rillframe Bridge.py>" <transfer folder>
Set FAKE_END_EXCLUSIVE=1 to make AppendToTimeline treat endFrame as one past the last frame.
"""
import importlib.util
import itertools
import os
import sys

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


class Timeline:
    def __init__(self, name):
        self.name = name
        self.tracks = {"video": [[]], "audio": [[]], "subtitle": []}
        self.markers = {}
        self.start = 86400

    def GetName(self):
        return self.name

    def GetSetting(self, key):
        return "24.0" if key == "timelineFrameRate" else ""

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

    def DetectSceneCuts(self):
        return True

    def GetTrackName(self, kind, index):
        return "%s %d" % (kind.capitalize(), index)

    def GetIsTrackEnabled(self, kind, index):
        return True

    def GetIsTrackLocked(self, kind, index):
        return False

    def SetTrackEnable(self, kind, index, on):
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


class Project:
    def __init__(self):
        self.timelines, self.current = [], None
        self.pool = MediaPool(self)

    def GetName(self):
        return "Stand-in project"

    def GetMediaPool(self):
        return self.pool

    def GetCurrentTimeline(self):
        return self.current

    def SetCurrentTimeline(self, timeline):
        self.current = timeline
        return True


class Manager:
    def __init__(self):
        self.project = Project()

    def GetCurrentProject(self):
        return self.project


class Resolve:
    def __init__(self):
        self.manager, self.page = Manager(), "edit"

    def GetProjectManager(self):
        return self.manager

    def OpenPage(self, name):
        self.page = name
        return True


if __name__ == "__main__":
    spec = importlib.util.spec_from_file_location("rillframe_bridge", sys.argv[1])
    bridge = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(bridge)
    bridge.serve(Resolve(), sys.argv[2], idle_exit=30, poll=0.02)
