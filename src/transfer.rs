//! Moving a timeline to the other editor. This only happens when the user asks for it; each
//! editor otherwise works and exports on its own.
//!
//! Interchange XML carries cuts, sources, audio clips and markers. A clip with no editable
//! equivalent on the other side (a title, a graded or effected shot) is rendered by the editor
//! that owns it and placed as media, so the picture survives; the report lists every such clip.
use crate::{
    agent::emit,
    editor,
    project::{uid, Session},
    resolve,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

/// Effects every clip carries, and which interchange XML already describes.
const INTRINSIC: &[&str] = &["motion", "opacity", "time_remap", "volume", "channel_volume", "panner"];

fn tag<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = block.find(&open)? + open.len();
    Some(&block[start..start + block[start..].find(&format!("</{name}>"))?])
}
fn file_url(path: &Path) -> String {
    let mut out = String::from("file://localhost");
    let text = path.to_string_lossy().replace('\\', "/");
    if !text.starts_with('/') {
        out.push('/');
    }
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
fn xml_text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

struct Piece {
    /// Byte range of the whole `<clipitem>` element.
    span: (usize, usize),
    track: usize,
    name: String,
    start: i64,
    end: i64,
    file: String,
}

/// Picture clip items in document order with their track number.
fn clip_items(xml: &str) -> Vec<Piece> {
    let mut out = vec![];
    let Some(video) = xml.find("<video>") else {
        return out;
    };
    let limit = xml[video..].find("</video>\n      <audio>").or_else(|| xml[video..].rfind("</video>")).map(|i| video + i).unwrap_or(xml.len());
    let (mut at, mut track) = (video, 0);
    loop {
        let next_track = xml[at..limit].find("<track>").map(|i| at + i);
        let next_clip = xml[at..limit].find("<clipitem").map(|i| at + i);
        match (next_track, next_clip) {
            (Some(t), c) if c.is_none_or(|c| t < c) => {
                track += 1;
                at = t + 7;
            }
            (_, Some(c)) => {
                let Some(close) = xml[c..].find("</clipitem>") else {
                    break;
                };
                let end = c + close + "</clipitem>".len();
                let block = &xml[c..end];
                let file = block.find("<file id=\"").map(|i| {
                    let rest = &block[i + 10..];
                    rest[..rest.find('"').unwrap_or(0)].to_owned()
                });
                if let (Some(file), Some(name), Some(start), Some(stop)) = (
                    file,
                    tag(block, "name"),
                    tag(block, "start").and_then(|t| t.trim().parse().ok()),
                    tag(block, "end").and_then(|t| t.trim().parse().ok()),
                ) {
                    out.push(Piece { span: (c, end), track, name: name.to_owned(), start, end: stop, file });
                }
                at = end;
            }
            _ => break,
        }
    }
    out
}

/// Render one FilmCraft clip on its own, with everything applied to it, at full size.
fn render_alone(project: &Path, state: &Value, clip: &Value, out: &Path, alpha: bool) -> Result<()> {
    // Deleting a clip's linked sound would take the picture with it, so linked partners stay;
    // the render carries no audio anyway.
    let partner = |c: &Value| !clip["link"].is_null() && c["link"] == clip["link"];
    let others: Vec<&Value> = state["clips"].as_array().into_iter().flatten().filter(|c| c["id"] != clip["id"] && !partner(c)).map(|c| &c["id"]).collect();
    let mut commands = vec![];
    if !others.is_empty() {
        commands.push(editor::command("timeline.delete", json!({"clips":others,"ripple":false})));
    }
    commands.push(editor::command(
        "file.exportMedia",
        json!({"path":out,"format":"prores","proresProfile":if alpha { "4444" } else { "hq" },"alpha":alpha,"audio":false,
            "range":"custom","startSeconds":clip["start"],"endSeconds":clip["end"],"wait":true}),
    ));
    let scratch = tempfile::tempdir()?;
    editor::batch(Some(project), &scratch.path().join("flatten.fcproj"), &commands)?;
    ensure!(fs::metadata(out).map(|m| m.len()).unwrap_or(0) > 0, "FilmCraft did not render {}", out.display());
    Ok(())
}

/// Write interchange XML for a FilmCraft project in which every clip the XML cannot describe
/// is replaced by a FilmCraft render of that clip. Returns the report for the user.
pub fn filmcraft_xml(s: &Session, xml_path: &Path, bake_effects: bool) -> Result<Value> {
    let project = s.current();
    let info = editor::transfer(&project, xml_path)?;
    let state = editor::inspect(&project)?;
    let mut xml = fs::read_to_string(xml_path)?;
    let rate = &state["settings"]["frame_rate"];
    let fps = rate["num"].as_f64().unwrap_or(24.) / rate["den"].as_f64().unwrap_or(1.).max(1e-9);
    let timebase = tag(&xml, "timebase").and_then(|t| t.trim().parse::<u32>().ok()).unwrap_or(fps.round() as u32);
    let ntsc = tag(&xml, "ntsc").is_some_and(|t| t.trim() == "TRUE");
    let (width, height) = (state["settings"]["width"].as_u64().unwrap_or(1920), state["settings"]["height"].as_u64().unwrap_or(1080));
    let folder = xml_path.with_extension("media");
    let (mut flattened, mut review): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
    let pieces = clip_items(&xml);
    // Whether any graded shot is left for the destination editor to grade again.
    let mut graded = false;
    // Later items first, so earlier byte positions stay valid while the text is rewritten.
    for (index, piece) in pieces.iter().enumerate().rev() {
        let undefined = !xml.contains(&format!("<file id=\"{}\">", piece.file));
        let seconds = piece.start as f64 / fps;
        let clip = state["clips"].as_array().into_iter().flatten().find(|c| {
            c["track"] == format!("V{}", piece.track) && c["name"] == piece.name && (c["start"].as_f64().unwrap_or(-1.) - seconds).abs() < 1.5 / fps
        });
        let extra: Vec<&str> = clip.map(|c| crate::finishing::stack(c).iter().filter(|e| e["enabled"] != false).filter_map(|e| e["effect"].as_str()).filter(|e| !INTRINSIC.contains(e))
            .map(|e| if e == "lumetri" { "colour grade" } else { e }).collect()).unwrap_or_default();
        graded |= extra.contains(&"colour grade") && !undefined && !bake_effects;
        let at = format!("{:.2}s on V{}", seconds, piece.track);
        if !undefined && extra.is_empty() {
            continue;
        }
        let Some(clip) = clip else {
            review.push(json!(format!("“{}” at {at} has no editable equivalent and could not be matched for rendering; recreate it in the destination editor.", piece.name)));
            continue;
        };
        if !undefined && !bake_effects {
            review.push(json!(format!("“{}” at {at} keeps its cut but not its {}; redo them in the destination editor.", piece.name, extra.join(", "))));
            continue;
        }
        fs::create_dir_all(&folder)?;
        let out = folder.join(format!("{:02}-{}.mov", index + 1, piece.name.chars().filter(|c| c.is_alphanumeric()).take(24).collect::<String>()));
        emit(&format!("Rendering “{}” so its picture survives the transfer", piece.name));
        render_alone(&project, &state, clip, &out, undefined)?;
        let frames = piece.end - piece.start;
        let id = format!("file-flat-{}", index + 1);
        let definition = format!(
            "<file id=\"{id}\"><name>{}</name><pathurl>{}</pathurl><rate><timebase>{timebase}</timebase><ntsc>{}</ntsc></rate><duration>{frames}</duration><media><video><samplecharacteristics><rate><timebase>{timebase}</timebase><ntsc>{}</ntsc></rate><width>{width}</width><height>{height}</height><anamorphic>FALSE</anamorphic><pixelaspectratio>square</pixelaspectratio><fielddominance>none</fielddominance></samplecharacteristics></video></media></file>",
            xml_text(&out.file_name().unwrap().to_string_lossy()), file_url(&out), if ntsc { "TRUE" } else { "FALSE" }, if ntsc { "TRUE" } else { "FALSE" });
        let mut block = xml[piece.span.0..piece.span.1].to_owned();
        // The first use of a source defines it; later uses (its audio) refer back to it.
        let mut moved = None;
        if let Some(open) = block.find(&format!("<file id=\"{}\">", piece.file)) {
            let close = open + block[open..].find("</file>").context("Malformed interchange XML")? + 7;
            moved = Some(block[open..close].to_owned());
            block.replace_range(open..close, &definition);
        } else {
            block = block.replacen(&format!("<file id=\"{}\"/>", piece.file), &definition, 1);
        }
        // The render already contains motion, text, grade and effects.
        while let Some(open) = block.find("<filter>") {
            let Some(close) = block[open..].find("</filter>") else { break };
            block.replace_range(open..open + close + 9, "");
        }
        for key in ["pproTicksIn", "pproTicksOut"] {
            if let Some(open) = block.find(&format!("<{key}>")) {
                let close = open + block[open..].find(&format!("</{key}>")).unwrap_or(0) + key.len() + 3;
                block.replace_range(open..close, "");
            }
        }
        for (key, value) in [("in", 0), ("out", frames), ("duration", frames)] {
            if let Some(open) = block.find(&format!("<{key}>")) {
                let close = open + block[open..].find(&format!("</{key}>")).unwrap_or(0);
                block.replace_range(open + key.len() + 2..close, &value.to_string());
            }
        }
        block = block.replacen("<masterclipid>", &format!("<masterclipid>flat-{}-", index + 1), 1);
        xml.replace_range(piece.span.0..piece.span.1, &block);
        if let Some(original) = moved {
            let reference = format!("<file id=\"{}\"/>", piece.file);
            if let Some(next) = xml.find(&reference) {
                xml.replace_range(next..next + reference.len(), &original);
            }
        }
        flattened.push(json!({"name":piece.name,"at":seconds,"track":format!("V{}", piece.track),"file":out,
            "why":if undefined { "Title or graphic: rendered with transparency; its text is no longer editable.".to_owned() } else { format!("Rendered with its {}; the original source and grade are no longer adjustable on this clip.", extra.join(", ")) }}));
    }
    fs::write(xml_path, &xml)?;
    flattened.reverse();
    review.reverse();
    let rendered: Vec<&str> = flattened.iter().filter_map(|f| f["name"].as_str()).collect();
    // FilmCraft's own notes about clips that were then rendered no longer apply.
    for line in info["report"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        // Grade details only matter when a graded shot was sent ungraded.
        if !rendered.iter().any(|name| line.contains(&format!("\"{name}\""))) && (graded || !line.contains("Lumetri")) {
            review.push(json!(line));
        }
    }
    review.push(json!("Check transitions, speed changes, audio levels and track mix in the destination editor: interchange XML carries only their common forms."));
    Ok(json!({"path":xml_path,"flattened":flattened,"review":review,"media":if flattened.is_empty() { Value::Null } else { json!(folder) }}))
}

/// Send a FilmCraft project's timeline to Resolve (or just write the XML).
pub fn to_resolve(s: &Session, v: &Value, import: bool) -> Result<Value> {
    let p = s.output("xml")?;
    let mut out = filmcraft_xml(s, &p, v["bakeEffects"] != false)?;
    out["editor"] = json!(editor::locate("Resolve"));
    out["imported"] = json!(false);
    out["message"] = json!("");
    if !import {
        return Ok(out);
    }
    let imported = resolve::alive() && resolve::call(&[json!({"op":"import_timeline","path":p})]).is_ok();
    if imported {
        // The transferred timeline now belongs to Resolve, which also exports it.
        let view = resolve::inspect()?;
        if let Some(target) = v["bindSession"].as_str().map(PathBuf::from) {
            let mut bound = Session::new_resolve(&target, &format!("{} · Resolve", s.d.name), view["project"].as_str())?;
            bound.d.resolve["timeline"] = view["timeline"].clone();
            bound.d.resolve["view"] = view.clone();
            bound.save()?;
            out["session"] = json!(target);
        }
        out["timeline"] = view["timeline"].clone();
    } else {
        // Read by the Rillframe Import Timeline menu script inside Resolve.
        let transfer_dir = resolve::dir();
        fs::create_dir_all(&transfer_dir)?;
        let pointer = tempfile::NamedTempFile::new_in(&transfer_dir)?;
        serde_json::to_writer(pointer.as_file(), &json!({"path":p}))?;
        pointer.as_file().sync_all()?;
        pointer.persist(transfer_dir.join("latest.json"))?;
    }
    out["imported"] = json!(imported);
    out["message"] = json!(if imported {
        "Imported into the open Resolve project. That timeline now belongs to Resolve and is exported by Resolve."
    } else {
        "Resolve is not connected. In Resolve choose Workspace → Scripts → Rillframe Import Timeline, or File → Import → Timeline and pick the XML."
    });
    Ok(out)
}

/// Bring a Resolve timeline into a new FilmCraft project. Titles and generators, which have no
/// source file, are rendered by Resolve one at a time with the other picture tracks switched off.
pub fn to_filmcraft(s: &mut Session, v: &Value) -> Result<Value> {
    ensure!(editor::locate("filmcraft-cli").is_some(), "FilmCraft was not found, so there is nowhere to transfer this timeline to.");
    let target = PathBuf::from(v["bindSession"].as_str().context("Missing destination project folder")?);
    let view = resolve::attach(s, false)?;
    ensure!(view["timeline"].is_string(), "The Resolve project has no timeline to transfer");
    let xml = s.output("xml")?;
    resolve::one(json!({"op":"export_timeline","path":xml}))?;
    let folder = xml.with_extension("media");
    let (mut flattened, mut review): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
    let caps = resolve::one(json!({"op":"capabilities"}))?;
    for clip in view["clips"].as_array().into_iter().flatten().filter(|c| c["generated"] == true && c["track"].as_str().is_some_and(|t| t.starts_with('V'))) {
        let name = clip["text"].as_str().filter(|t| !t.is_empty()).or(clip["name"].as_str()).unwrap_or("Title").to_owned();
        let at = clip["start"].as_f64().unwrap_or(0.);
        if caps["render"] != true {
            review.push(json!(format!("“{name}” at {at:.2}s is generated inside Resolve and this Resolve cannot render it from a script; render it on the Deliver page or recreate it in FilmCraft.")));
            continue;
        }
        fs::create_dir_all(&folder)?;
        emit(&format!("Rendering “{name}” in Resolve so its picture survives the transfer"));
        let isolated = resolve::one(json!({"op":"isolate","clip":clip["id"]}))?;
        let stem = format!("title-{}", &uid()[..8]);
        let render = || -> Result<Value> {
            let job = resolve::one(json!({"op":"render_start","dir":folder,"name":stem,"family":"prores","profile":"4444","alpha":true,"audio":false,
                "hardware":"off","start":isolated["start"],"end":isolated["end"]}))
                .or_else(|_| resolve::one(json!({"op":"render_start","dir":folder,"name":stem,"family":"dnxhr","profile":"444","alpha":true,"audio":false,
                    "hardware":"off","start":isolated["start"],"end":isolated["end"]})))?;
            loop {
                thread::sleep(Duration::from_millis(250));
                let state = resolve::one(json!({"op":"render_status","job":job["job"]}))?;
                match state["status"].as_str().unwrap_or("") {
                    "complete" => {
                        let _ = resolve::one(json!({"op":"render_forget","job":job["job"]}));
                        return Ok(json!({"path":state["path"].as_str().or(job["path"].as_str()),"notes":job["notes"]}));
                    }
                    "failed" | "cancelled" => {
                        let _ = resolve::one(json!({"op":"render_forget","job":job["job"]}));
                        anyhow::bail!("Resolve could not render the title: {}", state["error"].as_str().unwrap_or(""));
                    }
                    _ => {}
                }
            }
        };
        let result = render();
        // Whatever happened, the user's track switches go back the way they were.
        resolve::one(json!({"op":"restore_tracks","tracks":isolated["tracks"]}))?;
        match result {
            Ok(done) => flattened.push(json!({"name":name,"at":at,"track":clip["track"],"file":done["path"],"duration":clip["end"].as_f64().unwrap_or(at) - at,
                "why":"Title or generator: rendered by Resolve with transparency where the codec allows; its text is no longer editable."})),
            Err(e) => review.push(json!(format!("“{name}” at {at:.2}s could not be rendered ({e:#}); recreate it in FilmCraft."))),
        }
    }
    // Build the FilmCraft project from the XML, then lay the rendered titles over it.
    let scratch = tempfile::tempdir()?;
    let built = scratch.path().join("transfer.fcproj");
    let reports = editor::batch(None, &built, &[editor::command("file.import", json!({"paths":[xml]}))])?;
    for line in reports.iter().flat_map(|r| r["result"]["documents"].as_array().into_iter().flatten()).flat_map(|d| d["report"].as_array().into_iter().flatten()) {
        review.push(line.clone());
    }
    let mut fc = Session::new(&target, &format!("{} · FilmCraft", s.d.name), Some(&built))?;
    for title in &flattened {
        let Some(file) = title["file"].as_str() else { continue };
        let state = fc.edit(&[editor::command("file.import", json!({"paths":[file]}))], "Imported rendered title", None, None)?;
        let stem = Path::new(file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(item) = state["media"].as_array().into_iter().flatten().find(|m| m["name"] == stem.as_str()) else {
            review.push(json!(format!("The rendered title “{}” could not be found after import.", title["name"].as_str().unwrap_or(""))));
            continue;
        };
        let track = title["track"].as_str().unwrap_or("V2");
        let exists = state["videoTracks"].as_array().is_some_and(|t| track[1..].parse::<usize>().is_ok_and(|n| n <= t.len()));
        let seconds = title["at"].as_f64().unwrap_or(0.);
        fc.edit(
            &[editor::command("timeline.place", json!({"item":item["id"],"time":(seconds * editor::TICKS).round() as i64,"sourceIn":0,
                "duration":(title["duration"].as_f64().unwrap_or(1.) * editor::TICKS).round() as i64,"video":true,"audio":false,"insert":false,
                "track":if exists { track } else { "new" }}))],
            "Placed rendered title",
            None,
            None,
        )?;
    }
    review.push(json!("Check grades, Fusion effects, transitions, speed changes and audio levels in FilmCraft: interchange XML carries only cuts, sources, audio clips and markers from Resolve."));
    Ok(json!({"session":target,"path":xml,"flattened":flattened,"review":review,"imported":true,
        "message":"A new FilmCraft project holds the transferred timeline. It belongs to FilmCraft and is exported by FilmCraft; the Resolve project is unchanged."}))
}
