# Rillframe

Rillframe is a Windows desktop application for editing footage with prompts and manual controls. The C# WPF interface talks to a Rust engine. FilmCraft reads the source media, applies edits and renders. A local language model or an API service plans edits from the brief and timeline metadata.

## First edit

1. Install **dist/Rillframe-Setup.exe** and open **Rillframe** from Start. FilmCraft and its CLI must be installed. The Projects screen lets you create a project, open a saved session or FilmCraft project, continue your last project, or explore the four-clip Sintel sample.
2. Choose **Import** to add your footage. Select a source in the media bin and append it, or describe the source range in your prompt.
3. Choose **Model**. For local inference, select a GGUF model and a compatible llama-server executable. Rillframe discovers supported local cache locations and lets you browse. Runtime support, quantization and available memory determine which models run. For a chat-completions API, supply the base URL ending in /v1, the served model name and an optional key. Keys stay in memory. The configured endpoint receives the brief, filenames and edit metadata.
4. In **Agent**, enter a brief and choose **Build plan** to inspect the milestones, then **Resume run** to apply them. **Run full edit** starts the complete workflow immediately. For the sample, try “Add a timeline marker named First cut at two seconds.” The panel shows verified steps, review findings and checkpoint activity. You can pause, add direction and resume from a saved checkpoint.
5. To see subsequent edits in the FilmCraft desktop editor, click **FilmCraft ↗**. Rillframe links to a separate writable project in a visible FilmCraft window. Use **Capture live FilmCraft edits** in the project menu after manual changes there.

## Editing

Select a timeline clip and switch between Edit, Color, Effects and Audio. The monitor shows a FilmCraft-rendered frame at the playhead. Playback prepares short proxies as needed. Color controls include primary correction, three-way wheels, curves, a histogram of the displayed frame, creative looks and .cube LUTs. The effects browser reads the installed FilmCraft catalog. Parameters, keyframes, transitions and masks operate on native project data.

The assistant plans from source names, instructions and timeline metadata. Give shot notes or timecodes for decisions that depend on dialogue or picture content. Each committed edit creates a revision referencing the source media. After the last step, the model compares the brief with the timeline metadata and verified work. It can pass the cut, request input, or queue corrections. The engine checks each correction and allows up to three correction passes before asking for direction. The project retains the plan, confirmed steps and review findings. **Save project** (Ctrl+S) also saves the brief draft. **Save project as** creates a new project folder with all revisions and run history. Open its session.json to continue. Both projects reference the original source media. The project menu provides revision history and recovery. Default sessions live under %LOCALAPPDATA%\Cutline\Sessions. CUTLINE_HOME overrides the desktop application data location.

## DaVinci Resolve

Choose **Resolve ↗** on the toolbar to prepare an editable Final Cut Pro 7 XML timeline. When external scripting connects to an open project, Rillframe imports the timeline and selects Resolve’s Edit page. With the Windows installer, **Workspace → Scripts → Rillframe Import Timeline** in Resolve imports the most recently prepared timeline into the active project. Resolve scans for new menu scripts at startup. The transfer dialog also offers **Copy XML path** for the standard **Ctrl+Shift+I** timeline importer.

Each transfer creates a snapshot. Later changes require another transfer. XML carries the supported timeline structure and source references. Review the translation report, grades, titles, transitions and audio settings in the destination editor. For the rendered FilmCraft appearance, choose a video export. The same timeline XML is available for Premiere import.

## Build and verify

Run **.\build.ps1 -Test -Setup** on Windows with Rust, a Windows linker, the .NET Framework 4.8 C# compiler, FilmCraft and Inno Setup 6 installed. The script also recognizes the isolated toolchain under %LOCALAPPDATA%\CutlineBuild.

The workflow tests exercise real cuts, frame and video renders, XML transfer, rollback and resume. **.\tests\local-smoke.ps1** checks edits requested from a real local GGUF model. **.\tests\hour-edit.ps1 -FFmpeg <path>** builds an hour-long test source and checks a full 320×180 render with picture and audio, finishing edits near the end and source-byte preservation.

Sample footage uses the Sintel trailer, © Blender Foundation, licensed under Creative Commons Attribution 3.0. Source and license details are in desktop/Sample/CREDITS.txt. The installer includes four excerpts. See [Sintel sharing](https://durian.blender.org/sharing/) and [FilmCraft’s automation interface](https://github.com/storytold/filmcraft/blob/main/docs/agents.md).
