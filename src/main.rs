use anyhow::{bail, ensure, Context, Result};
use cutline_engine::{agent, editor, model, project::Session};
use serde_json::{json, Value};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
};
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().with_context(|| format!("Missing {k}"))
}
fn run(v: Value) -> Result<Value> {
    let op = field(&v, "cmd")?;
    if op != "preview_plan" {
        cutline_engine::live::configure(&v["live"])?;
    }
    if op == "discover" {
        return Ok(model::defaults());
    }
    if op == "resolve_status" {
        let alive = cutline_engine::resolve::alive();
        return Ok(json!({
            "alive": alive,
            "folder": cutline_engine::resolve::dir(),
            "timeline": if alive { cutline_engine::resolve::inspect()? } else { Value::Null },
        }));
    }
    if op == "resolve_ops" {
        return cutline_engine::resolve::apply(serde_json::from_value(v["ops"].clone())?);
    }
    if op == "commands" {
        // The FilmCraft commands the agent may run, optionally narrowed by a plain-language query.
        let query = v["query"].as_str().unwrap_or("");
        let found = if query.trim().is_empty() {
            cutline_engine::native::catalog()?
                .iter()
                .filter(|c| c["id"].as_str().is_some_and(cutline_engine::native::allowed))
                .map(|c| json!({"id":c["id"],"label":c["label"],"params":c["params"]}))
                .collect()
        } else {
            cutline_engine::native::search(query, 40)?
        };
        return Ok(json!({ "commands": found }));
    }
    if op == "catalog" {
        return Ok(cutline_engine::finishing::catalog()?.clone());
    }
    let dir = PathBuf::from(field(&v, "session")?);
    if op == "sample" {
        let mut s = Session::new(&dir, "Sintel · Sample edit", None)?;
        let assets = std::env::current_exe()?
            .parent()
            .context("Missing app directory")?
            .join("Sample");
        let names = ["Flight", "Market", "Snow pass", "Dunes"];
        let paths: Vec<_> = names
            .iter()
            .map(|n| assets.join(format!("{n}.mp4")))
            .collect();
        ensure!(paths.iter().all(|p| p.is_file()), "Sample media is missing");
        let state = s.edit(
            &[
                editor::command("file.import", json!({"paths":paths})),
                editor::command(
                    "sequence.settings",
                    json!({"width":1280,"height":720,"fps":24}),
                ),
            ],
            "Imported sample media",
            None,
            None,
        )?;
        let mut edits = vec![];
        let mut frame = 0;
        for name in names {
            let item = state["media"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["name"] == format!("{name}.mp4"))
                .context("Sample item missing")?;
            let frames = (item["duration"].as_f64().unwrap_or(0.) * 24.).floor() as i64;
            edits.push(editor::command("timeline.place",json!({"item":item["id"],"frame":frame,"duration":{"frame":frames},"track":"V1","audioTrack":"A1"})));
            frame += frames;
        }
        s.edit(&edits, "Assembled sample sequence", None, None)?;
        return s.status();
    }
    if op == "create" {
        let s = Session::new(
            &dir,
            field(&v, "name")?,
            v["existing"].as_str().map(Path::new),
        )?;
        return s.status();
    }
    if op == "resolve_agent" {
        // Works in the open Resolve project; the session folder only holds the run log.
        ensure!(dir.join("session.json").is_file(), "Missing session");
        let pause = dir.join("pause.request");
        if pause.exists() {
            fs::remove_file(pause)?;
        }
        return cutline_engine::resolve::run(
            &dir,
            serde_json::from_value(v["config"].clone())?,
            field(&v, "brief")?,
        );
    }
    if op == "pause" {
        ensure!(dir.join("session.json").is_file(), "Missing session");
        fs::write(dir.join("pause.request"), b"pause")?;
        return Ok(json!({}));
    }
    let mut s = Session::open(&dir)?;
    match op {
        "status" => return s.status(),
        "measure_mix" => {
            let start = v["at"].as_f64().context("Missing start time")?;
            let end = (start + v["duration"].as_f64().unwrap_or(3.)).min(
                editor::inspect(&s.current())?["duration"]
                    .as_f64()
                    .unwrap_or(0.),
            );
            return cutline_engine::measure::mix(&s.current(), start, end);
        }
        "compare_frames" => {
            let at = v["at"].as_f64().context("Missing target time")?;
            let reference = v["reference"].as_f64().context("Missing reference time")?;
            let duration = editor::inspect(&s.current())?["duration"]
                .as_f64()
                .unwrap_or(0.);
            ensure!(
                at >= 0. && at < duration && reference >= 0. && reference < duration,
                "Frame outside timeline"
            );
            return Ok(
                json!({"rgbDistance":cutline_engine::measure::color_delta(&s.current(),at,reference)?}),
            );
        }

        "transcribe_source" => {
            cutline_engine::dialogue::transcribe(
                &mut s,
                v["item"].as_u64().context("Select a source")?,
                Path::new(field(&v, "speechCli")?),
                Path::new(field(&v, "speechModel")?),
            )?;
        }
        "find_dialogue" => {
            return Ok(
                json!({"matches":cutline_engine::dialogue::search(&s,field(&v,"phrase")?,v["subtitles"]==true)?}),
            )
        }
        "save" => {
            s.d.draft = field(&v, "draft")?.to_owned();
            s.save()?;
        }
        "save_as" => {
            let dest = Path::new(field(&v, "destination")?);
            s.save_as(dest, field(&v, "draft")?)?;
            return Session::open(dest)?.status();
        }
        "edit" => {
            s.idle()?;
            let a: editor::Action = serde_json::from_value(v["action"].clone())?;
            let state = editor::inspect(&s.current())?;
            let cmds = editor::commands(&a, &state)?;
            s.edit(
                &cmds,
                v["label"].as_str().unwrap_or("Timeline edit"),
                Some(&a),
                Some(&state),
            )?;
        }
        "playback" => {
            let revision = s.current();
            let p = s.output("mp4")?;
            drop(s);
            let start = v["seconds"].as_f64().unwrap_or(0.);
            let duration = editor::inspect(&revision)?["duration"]
                .as_f64()
                .unwrap_or(0.);
            ensure!(
                start.is_finite() && start >= 0. && start < duration,
                "Playhead is outside the sequence"
            );
            let end = (start + 8.).min(duration);
            let result = editor::cli(
                Some(&revision),
                None,
                &[
                    "export",
                    p.to_str().context("Invalid path")?,
                    "--format",
                    "h264",
                    "--scale",
                    "0.4",
                    "--start",
                    &start.to_string(),
                    "--end",
                    &end.to_string(),
                ],
                None,
            );
            if let Err(e) = result {
                let _ = fs::remove_file(&p);
                return Err(e);
            }
            return Ok(json!({"path":p,"start":start,"end":end}));
        }
        "add" => {
            let paths = v["paths"].as_array().context("Select media files")?;
            ensure!(
                !paths.is_empty()
                    && paths.iter().all(|p| p
                        .as_str()
                        .is_some_and(|p| Path::new(p).is_absolute() && Path::new(p).is_file())),
                "Select existing media files"
            );
            if let Some(t) = s.d.task.as_mut() {
                t.plan.truncate(t.stage);
                t.operations.truncate(t.stage);
                t.shots.truncate(t.stage);
                t.shot_evidence.truncate(t.stage);
                t.reviewing = false;
                t.repair_passes = 0;
                t.feedback.clear();
                t.offset = 0;
            }
            s.edit(
                &[editor::command("file.import", json!({"paths":paths}))],
                "Imported media",
                None,
                None,
            )?;
        }
        "run" | "resume" => {
            if op == "run" {
                let focus = cutline_engine::project::capture_focus(&s, &v["focus"])?;
                s.begin_focused(field(&v, "brief")?, focus)?;
            } else if let Some(note) = v["note"].as_str().filter(|v| !v.trim().is_empty()) {
                let focus = cutline_engine::project::capture_focus(&s, &v["focus"])?;
                let t = s.d.task.as_mut().context("No active brief")?;
                t.directions.push(json!({"note":note,"previousFocus":t.focus,"previousPendingPlan":&t.plan[t.stage..],"newFocus":focus}));
                if !focus.is_null() {
                    t.focus = focus;
                }
                t.edit_scope = None;
                t.brief.push_str("\nUser clarification: ");
                t.brief.push_str(note);
                t.plan.truncate(t.stage);
                t.operations.truncate(t.stage);
                t.shots.truncate(t.stage);
                t.shot_evidence.truncate(t.stage);
                t.reviewing = false;
                t.repair_passes = 0;
                t.offset = 0;
                t.feedback.clear();
                s.d.draft.clear();
                s.save()?;
            }
            let pause = dir.join("pause.request");
            if pause.exists() {
                fs::remove_file(pause)?;
            }
            agent::run_mode(
                &mut s,
                serde_json::from_value(v["config"].clone())?,
                v["plan_only"] == true,
            )?;
        }
        "preview_plan" => {
            let pause = dir.join("pause.request");
            if pause.exists() {
                fs::remove_file(pause)?;
            }
            return cutline_engine::proposal::render(
                &s,
                serde_json::from_value(v["config"].clone())?,
            );
        }
        "preview_range" => {
            return cutline_engine::proposal::preview_range(
                &s,
                field(&v, "preview")?,
                v["at"].as_f64().context("Missing preview time")?,
            )
        }
        "accept_plan" | "discard_preview" => {
            cutline_engine::proposal::resolve(&mut s, field(&v, "preview")?, op == "accept_plan")?;
        }
        "end" => s.finish("Ended by editor")?,
        "restore" => s.restore(v["index"].as_u64().context("Select a revision")? as usize)?,
        "adopt" => s.adopt(Path::new(field(&v, "path")?))?,
        "live_start" => return cutline_engine::live::start(&s),
        "live_capture" => {
            s.idle()?;
            let live =
                cutline_engine::live::active().context("Open a live FilmCraft window first")?;
            let temp = tempfile::tempdir_in(&s.dir)?;
            let p = temp.path().join("manual.fcproj");
            live.capture(&p)?;
            s.adopt(&p)?;
        }
        "live_save" => {
            cutline_engine::live::active()
                .context("No live window")?
                .save()?;
            return Ok(json!({}));
        }
        "checkout" => {
            let p = s.output("fcproj")?;
            editor::save_copy(&s.current(), &p)?;
            let exe =
                editor::locate("filmcraft").context("FilmCraft desktop executable missing")?;
            std::process::Command::new(exe)
                .arg(&p)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            return Ok(json!({"path":p}));
        }
        "xml" | "resolve" => {
            let p = s.output("xml")?;
            let info = editor::transfer(&s.current(), &p)?;
            let mut message = String::new();
            let mut imported = false;
            if op == "resolve" {
                // fuscript runs with the SDK and Python/Lua runtime supplied by Resolve.
                let direct = || -> Result<()> {
                    let host =
                        editor::locate("Resolve").context("Resolve executable unavailable")?;
                    let name = format!("fuscript{}", std::env::consts::EXE_SUFFIX);
                    // Windows keeps fuscript beside Resolve; Linux keeps it in libs/Fusion.
                    let tool = [
                        host.with_file_name(&name),
                        host.parent()
                            .and_then(Path::parent)
                            .map(|root| root.join("libs").join("Fusion").join(&name))
                            .unwrap_or_default(),
                    ]
                    .into_iter()
                    .find(|p| p.is_file())
                    .context("Resolve's fuscript is unavailable")?;
                    let mut script = tempfile::Builder::new().suffix(".lua").tempfile()?;
                    use std::io::Write;
                    writeln!(script,"local r=bmd.scriptapp('Resolve'); local pm=r and r:GetProjectManager(); local pr=pm and pm:GetCurrentProject(); local mp=pr and pr:GetMediaPool(); local t=mp and mp:ImportTimelineFromFile(os.getenv('CUTLINE_TIMELINE'), {{importSourceClips=true}}); if t then pr:SetCurrentTimeline(t); r:OpenPage('edit'); print('CUTLINE_IMPORTED') end")?;
                    let r = editor::hidden(&tool)
                        .arg("-l")
                        .arg("lua")
                        .arg(script.path())
                        .env("CUTLINE_TIMELINE", &p)
                        .stdin(Stdio::null())
                        .output()?;
                    ensure!(
                        String::from_utf8_lossy(&r.stdout).contains("CUTLINE_IMPORTED"),
                        "No active Resolve scripting connection"
                    );
                    Ok(())
                };
                // The bridge inside Resolve works in the free version; fuscript needs Studio.
                let result = if cutline_engine::resolve::alive() {
                    cutline_engine::resolve::call(&[json!({"op":"import_timeline","path":p})])
                        .map(|_| ())
                } else {
                    direct()
                };
                imported = result.is_ok();
                if !imported {
                    // Read by the Rillframe Import Timeline menu script inside Resolve.
                    let transfer_dir = cutline_engine::resolve::dir();
                    fs::create_dir_all(&transfer_dir)?;
                    let pointer = tempfile::NamedTempFile::new_in(&transfer_dir)?;
                    serde_json::to_writer(pointer.as_file(), &json!({"path":p}))?;
                    pointer.as_file().sync_all()?;
                    pointer.persist(transfer_dir.join("latest.json"))?;
                }
                message=match result{Ok(())=>"Imported into the active Resolve project.".into(),Err(_)=>"Open a Resolve project and choose File > Import > Timeline to import the saved XML.".into()};
            }
            return Ok(
                json!({"path":p,"report":info["report"],"message":message,"imported":imported,"editor":editor::locate("Resolve")}),
            );
        }
        "lut" => {
            s.idle()?;
            let path = Path::new(field(&v, "path")?);
            ensure!(
                path.is_absolute()
                    && path.is_file()
                    && path
                        .extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("cube")),
                "Select an existing .cube file"
            );
            let before = editor::inspect(&s.current())?;
            let id = v["clip"].as_u64().context("Select video clip")?;
            let c = cutline_engine::finishing::clip(&before, id)?;
            ensure!(
                cutline_engine::finishing::video(c),
                "LUTs require a video clip"
            );
            s.edit(
                &[editor::command(
                    "lumetri.setInputLut",
                    json!({"clip":id,"path":path}),
                )],
                "Input LUT",
                None,
                Some(&before),
            )?;
        }
        "audition" => {
            let original = s.current();
            let out = s.output("png")?;
            drop(s);
            let before = editor::inspect(&original)?;
            let a: editor::Action = serde_json::from_value(v["action"].clone())?;
            let temp = tempfile::tempdir()?;
            let project = temp.path().join("audition.fcproj");
            editor::batch(Some(&original), &project, &editor::commands(&a, &before)?)?;
            let time = v["seconds"].as_f64().unwrap_or(0.);
            ensure!(time.is_finite() && time >= 0., "Invalid frame time");
            editor::cli(
                Some(&project),
                None,
                &[
                    "render",
                    "--seconds",
                    &time.to_string(),
                    "--scale",
                    "0.5",
                    "--out",
                    out.to_str().context("Invalid path")?,
                ],
                None,
            )?;
            return Ok(json!({"path":out}));
        }
        "thumbnail" => {
            let item = v["item"].as_u64().context("Missing media id")?;
            let p = s.output("png")?;
            let temp = tempfile::tempdir_in(&s.dir)?;
            let project = temp.path().join("thumbnail.fcproj");
            editor::batch(
                Some(&s.current()),
                &project,
                &[editor::command(
                    "file.newSequenceFromClip",
                    json!({"items":[item]}),
                )],
            )?;
            editor::cli(
                Some(&project),
                None,
                &[
                    "render",
                    "--seconds",
                    "0",
                    "--scale",
                    "0.2",
                    "--out",
                    p.to_str().context("Invalid path")?,
                ],
                None,
            )?;
            return Ok(json!({"path":p}));
        }
        "preview" => {
            let seconds = v["seconds"].as_f64().unwrap_or(0.);
            ensure!(seconds.is_finite() && seconds >= 0., "Invalid preview time");
            let p = s.output("png")?;
            let revision = s.current();
            drop(s);
            editor::cli(
                Some(&revision),
                None,
                &[
                    "render",
                    "--seconds",
                    &seconds.to_string(),
                    "--out",
                    p.to_str().context("Invalid preview path")?,
                    "--scale",
                    "0.65",
                ],
                None,
            )?;
            return Ok(json!({"path":p}));
        }
        "export" => {
            let format = v["format"].as_str().unwrap_or("h264");
            let ext = match format {
                "h264" | "hevc" => "mp4",
                "prores" | "dnxhr" => "mov",
                "wav" => "wav",
                _ => bail!("Unknown export format"),
            };
            let p = s.output(ext)?;
            let result = editor::cli(
                Some(&s.current()),
                None,
                &[
                    "export",
                    p.to_str().context("Invalid output path")?,
                    "--format",
                    format,
                ],
                None,
            );
            if let Err(e) = result {
                let _ = fs::remove_file(&p);
                return Err(e);
            }
            ensure!(fs::metadata(&p)?.len() > 0, "Empty render");
            return Ok(json!({"path":p}));
        }
        _ => bail!("Unknown engine command"),
    }
    s.status()
}
// A persistent editor window must not keep the desktop IPC pipes open after this process exits.
#[cfg(windows)]
fn isolate_standard_handles() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(kind: u32) -> *mut std::ffi::c_void;
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    for kind in [-10i32, -11, -12] {
        unsafe {
            SetHandleInformation(GetStdHandle(kind as u32), 1, 0);
        }
    }
}
fn main() {
    #[cfg(windows)]
    isolate_standard_handles();
    let result = serde_json::from_reader(io::stdin().lock())
        .context("Invalid request")
        .and_then(run);
    match result {
        Ok(v) => println!("{}", json!({"ok":true,"result":v})),
        Err(e) => {
            println!("{}", json!({"ok":false,"error":format!("{e:#}")}));
            std::process::exit(1);
        }
    }
}
