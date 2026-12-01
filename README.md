# Rillframe

Rillframe is a desktop application for Windows and Linux (tested on Ubuntu 26.04) for editing footage with prompts and manual controls. The C# Avalonia interface talks to a Rust engine. FilmCraft reads the source media, applies edits and renders. A local language model or an API service plans edits from the brief and timeline metadata.

## First edit

1. On Windows, install **dist/Rillframe-Setup.exe** and open **Rillframe** from Start. On Ubuntu, see [Ubuntu and other Linux](#ubuntu-and-other-linux). FilmCraft and its CLI must be installed. The Projects screen lets you create a project, open a saved session or FilmCraft project, continue your last project, or explore the four-clip Sintel sample.
2. Choose **Import** to add your footage. Select a source in the media bin and append it, or describe the source range in your prompt.
3. Choose **Model**. For local inference, select a GGUF model and a compatible llama-server executable. Rillframe discovers supported local cache locations and lets you browse. Runtime support, quantization and available memory determine which models run. For a chat-completions API, supply the base URL ending in /v1, the served model name and an optional key. Keys stay in memory. The configured endpoint receives the brief, filenames and edit metadata. A third source, a signed-in assistant, answers through the command-line tool of a subscription you already use: Claude (the tool on PATH, or the one bundled with the Claude desktop app), Codex for a ChatGPT sign-in, or Gemini for a Google sign-in. Sign in to that tool once yourself; Rillframe never reads its credentials. Enable **Use source .vtt and .srt files in AI plans** to include matching source subtitle excerpts. Enable **Analyze source footage** to describe sampled shots using a vision-capable model.
4. In **Agent**, enter a brief and choose **Build plan** to inspect the milestones, then **Resume run** to apply them. **Run full edit** starts the complete workflow immediately. For the sample, try “Add a timeline marker named First cut at two seconds.” The panel shows verified steps, review findings and checkpoint activity. You can pause, add direction and resume from a saved checkpoint.
5. To see subsequent edits in the FilmCraft desktop editor, click **FilmCraft ↗**. Rillframe links to a separate writable project in a visible FilmCraft window. Use **Capture live FilmCraft edits** in the project menu after manual changes there.

## Editing

Select a timeline clip and switch between Edit, Color, Effects and Audio. The monitor shows a FilmCraft-rendered frame at the playhead. Playback prepares short proxies as needed. Color controls include primary correction, three-way wheels, curves, a histogram of the displayed frame, creative looks and .cube LUTs. The effects browser reads the installed FilmCraft catalog. Parameters, keyframes, transitions and masks operate on native project data.

The assistant plans from source names, instructions and timeline metadata. Beyond its built-in actions it can search FilmCraft's command catalog and run any editing command as a native step: ripple, roll, slip and slide edits, lift and extract, nesting, multicamera, scene-cut detection, transcription, ducking and mixing. File, import, export and preference commands stay out of its reach. It can also query the project read-only before deciding. With a vision-capable model (set `vision` on an API connection, or supply an `mmproj` projector for a local GGUF) it is shown frames of the sources and of the cut when planning and reviewing, and can ask for frames at specific times. Without one, give shot notes or timecodes for decisions that depend on picture content. Each committed edit creates a revision referencing the source media. After the last step, the model compares the brief with the timeline metadata and verified work. It can pass the cut, request input, or queue corrections. The engine checks each correction and allows up to three correction passes before asking for direction. The project retains the plan, confirmed steps and review findings. **Save project** (Ctrl+S) also saves the brief draft. **Save project as** creates a new project folder with all revisions and run history. Open its session.json to continue. Both projects reference the original source media. The project menu provides revision history and recovery. Default sessions live under %LOCALAPPDATA%\Cutline\Sessions on Windows and ~/.local/share/Cutline/Sessions on Linux. CUTLINE_HOME overrides the desktop application data location.

For a scene revision, enable **Model → Analyze source footage** with a vision-capable endpoint or a local GGUF with one matching mmproj GGUF beside it. On the next plan, FilmCraft detects cuts in movie sources. Rillframe divides long shots into windows of up to eight seconds and asks the model about two frames from each window. It caches descriptions in the project and checks new or changed files on subsequent runs. Existing FilmCraft source transcripts supply timecoded dialogue. With analysis enabled, a compatible FilmCraft speech engine and installed speech model can also generate missing transcripts.

For dialogue edits, **Project → Find spoken phrase…** searches source transcripts and UTF-8 WebVTT or SRT files with the same filename stem as the video. The results show the source filename, in and out points, and surrounding words. Choose a result to append its picture and sound. To use adjacent subtitles in a model plan, enable **Model → Use source .vtt and .srt files in AI plans**. For example, enter `Place the spoken line "welcome you to this course on computer science" at the beginning.` FilmCraft word timings give word-level boundaries. Subtitle files give cue-level boundaries, which can include surrounding words. Placement follows the sequence frame rate.

For a mix, select a bin source and choose **Project → Layer source audio…**. Set the source range, choose an audio track, and use its fader in **Audio**. A brief such as “Duck A2 by 12 dB from 40 to 48 seconds with half-second fades” adds four volume keyframes and restores the track level at the end. **Measure mix at playhead** reads peak and RMS levels from a rendered passage. In **Color**, choose another timeline shot as a reference and select **Match to reference midpoint**. In an AI preview, review the rendered result, the change in mix levels and the RGB histogram distance between the matched frames.

Select a timeline occurrence, park the playhead and choose **Build plan**. Try “At the playhead, add a one-second cutaway of the audience and keep the speaker’s audio.” The plan records the source item, source in point and destination for each cutaway. A cutaway adds picture on an upper track. FilmCraft readback checks the source range, destination, original clips and sequence length. For a retake, select that cutaway and describe the replacement. A picture swap keeps the occurrence, timing, existing effects and sound. The planner can use earlier decisions tied to that occurrence after you move it.

Choose **Preview remaining edits** to render the saved plan in a separate project. Select each change to play up to twelve seconds around it and inspect the source evidence. **Apply reviewed edits** commits that version as one revision. **Return to plan** discards it. Enter a correction and choose **Update plan with direction** to revise the proposal. Each committed edit creates a revision referencing the source media. In a full edit run, after the last step the model compares the brief with the timeline metadata and verified work. It can pass the cut, request input, or queue corrections. The engine checks each correction and allows up to three correction passes before asking for direction. The project retains the plan, confirmed steps and review findings. **Save project** (Ctrl+S) also saves the brief draft. **Save project as** creates a new project folder with all revisions and run history. Open its session.json to continue. Both projects reference the original source media. The project menu provides revision history and recovery. Default sessions live under %LOCALAPPDATA%\Cutline\Sessions. CUTLINE_HOME overrides the desktop application data location.

## DaVinci Resolve

You can import footage, edit manually or with the agent, preview and export video entirely in Rillframe. The Resolve handoff is optional.

Choose **Resolve ↗** on the toolbar to prepare an editable Final Cut Pro 7 XML timeline. When external scripting connects to an open project, Rillframe imports the timeline and selects Resolve’s Edit page. With the Windows installer or the Linux install.sh, **Workspace → Scripts → Rillframe Import Timeline** in Resolve imports the most recently prepared timeline into the active project. Resolve scans for new menu scripts at startup. The transfer dialog also offers **Copy XML path** for the standard **Ctrl+Shift+I** timeline importer.

To let the assistant work inside Resolve itself, including the free version, choose **Workspace → Scripts → Rillframe Bridge** in Resolve and leave it running. While it runs, **Resolve ↗** imports the timeline without further steps, and the engine's `resolve_agent` command plans a brief and carries it out in the open Resolve project: new timelines, placing source excerpts, cuts, trims, moves, removals, markers, transforms, primary colour (CDL), tracks, Text+ titles and scene-cut detection. Resolve's scripting cannot trim or move a clip, so those steps replace the clip with new pieces cut from its source and drop any grade on it; transitions, speed, audio levels and keyframes are not available by this route, and Rillframe keeps no revisions of work done in Resolve. Delete bridge.json in the transfer folder, or close Resolve, to stop the bridge.

On Linux, Resolve looks for user scripts in ~/.local/share/DaVinciResolve/Fusion/Scripts, where install.sh puts both scripts, and Rillframe finds Resolve under /opt/resolve. The free version of Resolve for Linux cannot decode H.264, HEVC or AAC, so MP4 sources from phones and cameras show as offline or silent there. Transcode them to DNxHR or ProRes with PCM audio first, or use Resolve Studio.

Each transfer creates a snapshot. Later changes require another transfer. XML carries the supported timeline structure and source references. Review the translation report, grades, titles, transitions and audio settings in the destination editor. For the rendered FilmCraft appearance, choose a video export. The same timeline XML is available for Premiere import.

## Ubuntu and other Linux

Unpack **Rillframe-linux-x64.tar.gz** (or build it, below) and run **rillframe/install.sh**. It installs for your user only, without sudo: the app in ~/.local/share/rillframe, a `rillframe` launcher in ~/.local/bin, an entry in the applications menu and the Resolve menu scripts. **install.sh --uninstall** removes them again and keeps your projects. The app carries its own .NET runtime.

Rillframe also needs:

- **FilmCraft** for Linux, with `filmcraft` and `filmcraft-cli`. Rillframe looks on PATH, in ~/.local/bin, ~/.local/opt/filmcraft/bin and /opt/filmcraft/bin, or where FILMCRAFT_PATH and FILMCRAFT_CLI_PATH point.
- **VLC** for timeline playback: `sudo apt install vlc`. Without it, everything else works and the monitor still shows rendered frames.
- For local models, **llama-server** from llama.cpp on PATH or in ~/.local/bin (or LLAMA_SERVER_PATH). An API endpoint works without it.
- Optionally **xdotool**, so **FilmCraft ↗** can bring the linked FilmCraft window forward on X11 and XWayland.

Rillframe runs under both Wayland (through XWayland) and X11 sessions.

## Build and verify

On Ubuntu, install the build tools once:

```bash
sudo apt install build-essential pkg-config libssl-dev dotnet-sdk-10.0
```

Install Rust from https://rustup.rs, then run **./build.sh** to produce **dist/rillframe**. **./build.sh --test --package** also runs the engine tests (FilmCraft required) and writes dist/Rillframe-linux-x64.tar.gz.

On Windows, run **.\build.ps1 -Test -Setup** with Rust, a Windows linker, the .NET 10 SDK, FilmCraft and Inno Setup 6 installed. The script also recognizes the isolated toolchain under %LOCALAPPDATA%\CutlineBuild. Both scripts build the same desktop project in desktop/Rillframe.csproj.

The workflow tests exercise real cuts, frame and video renders, XML transfer, rollback and resume. **tests/local_smoke.py** checks edits requested from a real local GGUF model. **tests/hour_edit.py [ffmpeg]** builds an hour-long test source and checks a full 320×180 render with picture and audio, finishing edits near the end and source-byte preservation. Both run with Python 3 on Linux and Windows; the older .ps1 versions remain for Windows.

**tests/scene-revision.ps1** exercises source selection and reviewed edits on Windows.

**.\tests\production-edit.ps1** assembles distinct recordings end to end, finds a known quote, layers a bed, tests the fader and duck against rendered audio, and compares a graded shot with a reference. The test reopens the project and verifies the source hashes. Supply at least two distinctly named recordings with sound, a known transcript phrase, and an audible bed. The last source should have at least twelve seconds of sound and a different appearance from the first. Add **-ExportProxy** to render and probe the entire 320×180, 6 fps review copy with stereo audio.

Sample footage uses the Sintel trailer, © Blender Foundation, licensed under Creative Commons Attribution 3.0. Source and license details are in desktop/Sample/CREDITS.txt. The installer includes four excerpts. See [Sintel sharing](https://durian.blender.org/sharing/) and [FilmCraft’s automation interface](https://github.com/storytold/filmcraft/blob/main/docs/agents.md).
