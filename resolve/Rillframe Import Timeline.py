"""Import the timeline prepared by Rillframe into the active project."""
import json
import os
from pathlib import Path


def transfer_dir():
    """Where Rillframe leaves prepared timelines (same rule as the engine)."""
    override = os.environ.get("CUTLINE_RESOLVE_DIR")
    if override:
        return Path(override)
    local = os.environ.get("LOCALAPPDATA")
    xdg = os.environ.get("XDG_DATA_HOME")
    base = Path(local) if local else Path(xdg) if xdg and os.path.isabs(xdg) else Path.home() / ".local" / "share"
    return base / "Cutline" / "Resolve"


def import_rillframe_timeline(editor):
    pointer = transfer_dir() / "latest.json"
    if not pointer.is_file():
        raise RuntimeError("Choose Resolve in Rillframe to prepare a timeline first.")
    transfer = json.loads(pointer.read_text(encoding="utf-8"))
    timeline_file = Path(transfer["path"])
    if timeline_file.suffix.lower() != ".xml" or not timeline_file.is_file():
        raise RuntimeError("The prepared timeline is missing. Choose Resolve in Rillframe again.")
    project = editor.GetProjectManager().GetCurrentProject()
    if project is None:
        raise RuntimeError("Open the destination project in Resolve first.")
    timeline = project.GetMediaPool().ImportTimelineFromFile(
        str(timeline_file), {"importSourceClips": True}
    )
    if not timeline:
        raise RuntimeError("Resolve could not import " + str(timeline_file))
    if not project.SetCurrentTimeline(timeline):
        raise RuntimeError("Timeline imported. Select it in the media pool to open it.")
    editor.OpenPage("edit")
    print("Rillframe imported " + timeline.GetName())


if __name__ == "__main__":
    import_rillframe_timeline(resolve)
