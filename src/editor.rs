use anyhow::{anyhow, bail, ensure, Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub const TICKS: f64 = 254016000000.0;
pub fn hidden(exe: &Path) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut c = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c
}
/// Find an external program: `<NAME>_PATH` first, then the usual install locations for this
/// platform, then the folder holding the engine, then PATH.
pub fn locate(name: &str) -> Option<PathBuf> {
    let key = format!("{}_PATH", name.to_uppercase().replace('-', "_"));
    if let Some(p) = env::var_os(key).map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    // Linux file names are case-sensitive and Resolve's binary there is `resolve`.
    let mut files = vec![format!("{}{}", name, env::consts::EXE_SUFFIX)];
    if cfg!(not(windows)) && name != name.to_lowercase() {
        files.push(name.to_lowercase());
    }
    let mut dirs = vec![];
    let sub = match name {
        "llama-server" => "PiLocal/llama",
        "Resolve" => "Blackmagic Design/DaVinci Resolve",
        _ => "ArtCraft/FilmCraft",
    };
    for key in ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = env::var_os(key) {
            let mut p = PathBuf::from(base);
            if key == "LOCALAPPDATA" {
                p.push("Programs");
            }
            dirs.push(p.join(sub));
        }
    }
    if cfg!(not(windows)) {
        let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        match name {
            "Resolve" => dirs.push("/opt/resolve/bin".into()),
            "llama-server" => {
                dirs.push(home.join(".local/opt/llama/bin"));
                dirs.push(home.join(".local/opt/llama.cpp/build/bin"));
                dirs.push(home.join("llama.cpp/build/bin"));
            }
            _ => {
                dirs.push(home.join(".local/opt/filmcraft/bin"));
                dirs.push("/opt/filmcraft/bin".into());
                dirs.push("/opt/ArtCraft/FilmCraft".into());
            }
        }
        dirs.push(home.join(".local/bin"));
    }
    if let Some(own) = env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(own);
    }
    dirs.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    dirs.into_iter()
        .flat_map(|d| files.iter().map(move |f| d.join(f)).collect::<Vec<_>>())
        .find(|p| p.is_file())
}
pub fn cli(
    project: Option<&Path>,
    save: Option<&Path>,
    args: &[&str],
    input: Option<&str>,
) -> Result<String> {
    let exe = locate("filmcraft-cli")
        .context("FilmCraft CLI was not found. Set FILMCRAFT_CLI_PATH to its executable.")?;
    let mut c = hidden(&exe);
    c.arg("--compact");
    if let Some(p) = project {
        c.arg("--project").arg(p);
    }
    if let Some(p) = save {
        c.arg("--save-as").arg(p);
    }
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut child = c
        .args(args)
        .stdin(Stdio::piped())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()?;
    if let Some(mut pipe) = child.stdin.take() {
        if let Some(data) = input {
            pipe.write_all(data.as_bytes())?;
        }
    }
    let allowance = if args.first() == Some(&"export") {
        24 * 3600
    } else {
        600
    };
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed().as_secs() >= allowance {
            let _ = child.kill();
            let _ = child.wait();
            bail!("FilmCraft timed out while running {}", args[0]);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    if !status.success() {
        stderr.rewind()?;
        let mut message = String::new();
        stderr.read_to_string(&mut message)?;
        if message.trim().is_empty() {
            stdout.rewind()?;
            let mut output = String::new();
            stdout.read_to_string(&mut output)?;
            if let Some(error) = reports(&output)
                .iter()
                .rev()
                .filter_map(|report| report["error"].as_str())
                .find(|error| !error.trim().is_empty())
            {
                bail!("FilmCraft: {error}");
            }
            bail!("FilmCraft failed while running {} ({status})", args[0]);
        }
        bail!("FilmCraft: {}", message.trim());
    }
    stdout.rewind()?;
    let mut output = String::new();
    stdout.read_to_string(&mut output)?;
    Ok(output.trim().into())
}
pub fn command(id: &str, params: Value) -> Value {
    json!({"id":id,"params":params})
}
pub fn save_copy(source: &Path, target: &Path) -> Result<()> {
    let params = json!({"path":target}).to_string();
    cli(
        Some(source),
        None,
        &["exec", "file.saveCopy", &params],
        None,
    )?;
    ensure!(
        target.is_file(),
        "FilmCraft did not write the requested project copy"
    );
    Ok(())
}
/// Runs the commands in order and returns what each one reported.
pub fn batch(project: Option<&Path>, target: &Path, commands: &[Value]) -> Result<Vec<Value>> {
    let mut lines = commands
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    lines.push('\n');
    Ok(reports(&cli(project, Some(target), &["run", "-"], Some(&lines))?))
}
pub fn reports(output: &str) -> Vec<Value> {
    output
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}
/// A fingerprint of everything in the sequence and bins except where the cursor is.
fn digest(d: &Value) -> String {
    use std::hash::{Hash, Hasher};
    let mut sequence = d["sequence"].clone();
    if let Some(map) = sequence.as_object_mut() {
        for key in ["playhead", "selection", "gapSelection", "transitionSelection", "split"] {
            map.remove(key);
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    sequence.to_string().hash(&mut h);
    // The root bin is named after the revision file, so only its contents count.
    d["project"]["root"]["children"].to_string().hash(&mut h);
    format!("{:016x}", h.finish())
}
fn sec(v: &Value) -> f64 {
    v.as_f64().unwrap_or_default() / TICKS
}
fn media(node: &Value, out: &mut Vec<Value>) {
    if node.get("item").is_some() && node["type"] != "Sequence" {
        out.push(json!({"id":node["item"],"name":node["name"],"type":node["type"],"duration":sec(&node["duration"])}));
    }
    for child in node["children"].as_array().into_iter().flatten() {
        media(child, out);
    }
}
pub fn inspect(p: &Path) -> Result<Value> {
    let d: Value = serde_json::from_str(&cli(Some(p), None, &["inspect"], None)?)?;
    let s = &d["sequence"];
    ensure!(s.is_object(), "No active sequence");
    let mut pool = vec![];
    media(&d["project"]["root"], &mut pool);
    let (mut clips, mut transitions) = (vec![], vec![]);
    for (key, prefix) in [("video", "V"), ("audio", "A")] {
        for (i, lane) in s[key]
            .as_array()
            .context("Missing timeline tracks")?
            .iter()
            .enumerate()
        {
            let track = format!("{prefix}{}", i + 1);
            for c in lane["items"].as_array().into_iter().flatten() {
                clips.push(
                    json!({"id":c["clip"],"name":c["name"],"item":c["item"],"track":track,
                    "start":sec(&c["start"]),"end":sec(&c["end"]),"sourceIn":sec(&c["sourceIn"]),
                    "effects":c["effects"],"sourceOut":sec(&c["sourceOut"]),"reverse":c["reverse"],"gainDb":c["gainDb"],"speed":c["speed"],"link":c["link"]}),
                );
            }
            for t in lane["transitions"].as_array().into_iter().flatten() {
                transitions.push(json!({"track":track,"transition":t}));
            }
        }
    }
    let markers = s["markers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| json!({"text":m["name"],"at":sec(&m["start"])}))
        .collect::<Vec<_>>();
    let caption_data: Value =
        serde_json::from_str(&cli(Some(p), None, &["exec", "captions.list"], None)?)?;
    let tracks = caption_data["tracks"]
        .as_array()
        .context("Invalid caption inventory")?;
    let captions = tracks
        .iter()
        .flat_map(|t| t["captions"].as_array().into_iter().flatten())
        .collect::<Vec<_>>();
    let mixer: Value =
        serde_json::from_str(&cli(Some(p), None, &["exec", "mixer.inspect"], None)?)?;
    let strips: Vec<_> = mixer["strips"].as_array().context("Missing audio mixer")?.iter()
        .map(|t|json!({"track":t["ref"],"name":t["name"],"db":t["volumeDb"],"pan":t["pan"],
            "muted":t["muted"],"solo":t["solo"],"output":t["output"],"mode":t["mode"],"volumeKeys":t["lanes"]["volume"],"automated":t["lanes"].get("volume").is_some_and(|v| !v.is_null() && v.as_array().is_none_or(|a|!a.is_empty()))})).collect();
    Ok(
        json!({"audioMixer":strips,"videoTracks":s["video"].as_array().into_iter().flatten().map(|t|json!({"enabled":t["enabled"],"locked":t["locked"]})).collect::<Vec<_>>(),"name":s["name"],"settings":s["settings"],"duration":sec(&s["duration"]),"digest":digest(&d),"media":pool,"clips":clips,
        "markers":markers,"captions":captions,"captionTracks":tracks.len(),"transitions":transitions}),
    )
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Place {
        item: u64,
        at: f64,
        source: Option<f64>,
        duration: f64,
        track: Option<String>,
        insert: Option<bool>,
    },
    #[serde(rename = "replace_picture")]
    ReplacePicture {
        clip: u64,
        item: u64,
        source: f64,
    },
    Cutaway {
        item: u64,
        at: f64,
        source: f64,
        duration: f64,
    },
    Split {
        at: f64,
        track: Option<String>,
    },
    Trim {
        clip: u64,
        edge: Edge,
        frames: i32,
        ripple: Option<bool>,
    },
    Move {
        clip: u64,
        at: f64,
        track: String,
    },
    Remove {
        clip: u64,
        ripple: Option<bool>,
    },
    DuckTrack {
        track: String,
        at: f64,
        duration: f64,
        fade: f64,
        reduction_db: f64,
    },
    TrackLevel {
        track: String,
        db: f64,
    },
    PlaceAudio {
        item: u64,
        source: f64,
        at: f64,
        duration: f64,
        track: String,
    },
    MatchColor {
        clip: u64,
        at: f64,
        reference: f64,
    },
    Gain {
        clip: u64,
        db: f64,
    },
    Speed {
        clip: u64,
        percent: f64,
        ripple: Option<bool>,
    },
    Title {
        text: String,
        at: f64,
        duration: f64,
        size: Option<u16>,
    },
    Caption {
        text: String,
        at: f64,
        duration: f64,
    },
    Marker {
        text: String,
        at: f64,
    },
    Transition {
        clip: u64,
        edge: Edge,
        frames: u32,
        effect: Option<String>,
    },
    Grade {
        clip: u64,
        controls: std::collections::BTreeMap<String, f64>,
    },
    Look {
        clip: u64,
        preset: String,
    },
    Effect {
        clip: u64,
        effect: String,
        parameter: Option<String>,
        value: Option<Value>,
        at: Option<f64>,
    },
    RemoveEffect {
        clip: u64,
        index: usize,
    },
    Mask {
        clip: u64,
        shape: String,
        center: [f64; 2],
        size: [f64; 2],
    },
    Format {
        width: u32,
        height: u32,
        fps: f64,
    },
    /// Any other FilmCraft editing commands, run in order as one step.
    Native {
        commands: Vec<crate::native::Step>,
    },
}
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    In,
    Out,
}
fn time(s: f64) -> Result<i64> {
    ensure!(
        s.is_finite() && (0.0..=864000.0).contains(&s),
        "Invalid time in seconds"
    );
    Ok((s * TICKS).round() as i64)
}
fn positive(s: f64) -> Result<i64> {
    ensure!(s > 0., "Duration must be positive");
    time(s)
}
fn lane(s: &str) -> Result<&str> {
    ensure!(
        matches!(s.as_bytes().first(), Some(b'V' | b'A'))
            && s.get(1..)
                .and_then(|v| v.parse::<u8>().ok())
                .is_some_and(|n| n > 0 && n < 100),
        "Use V1, A1 or another numbered track"
    );
    Ok(s)
}
fn text_ok(s: &str) -> Result<&str> {
    ensure!(
        !s.trim().is_empty() && s.len() <= 8000,
        "Text must contain 1–8000 bytes"
    );
    Ok(s)
}
pub fn commands(a: &Action, s: &Value) -> Result<Vec<Value>> {
    use Action::*;
    let find = |key: &str, id: u64| -> Result<&Value> {
        s[key]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| r["id"] == id)
            .ok_or_else(|| anyhow!("Unknown {key} id {id}; inspect the current revision"))
    };
    let mut result = vec![];
    let c = match a {
        Place {
            item,
            at,
            source,
            duration,
            track,
            insert,
        } => {
            let m = find("media", *item)?;
            let start = source.unwrap_or(0.);
            let total = m["duration"].as_f64().unwrap_or_default();
            ensure!(
                total == 0. || (start < total && start + duration <= total + 0.000001),
                "Range exceeds media duration"
            );
            let mut p = json!({"item":item,"time":time(*at)?,"sourceIn":time(start)?,"insert":insert.unwrap_or(false)});
            if let Some(track) = track {
                p["track"] = json!(lane(track)?);
            }
            p["duration"] = json!(positive(*duration)?);
            command("timeline.place", p)
        }
        ReplacePicture { clip, item, source } => {
            let old = find("clips", *clip)?;
            let media = find("media", *item)?;
            ensure!(
                crate::finishing::video(old) && media["type"] != "Audio",
                "Choose a picture clip and a picture source"
            );
            let old_in = old["sourceIn"]
                .as_f64()
                .context("Missing source in point")?;
            let span = old["sourceOut"]
                .as_f64()
                .context("Missing source out point")?
                - old_in;
            let available = media["duration"]
                .as_f64()
                .context("Missing media duration")?
                - span;
            ensure!(
                span > 0. && *source >= 0. && *source <= available + 1e-6,
                "Replacement does not cover the existing source span"
            );
            let replace = command(
                "clip.replaceFromBin",
                json!({"clips":[clip],"item":item,"keepSourceIn":true}),
            );
            let delta = time(*source)? - time(old_in.min(available.max(0.)))?;
            if delta == 0 {
                replace
            } else {
                result.push(replace);
                command("timeline.slip", json!({"clip":clip,"delta":delta}))
            }
        }
        Cutaway {
            item,
            at,
            source,
            duration,
        } => {
            let media = find("media", *item)?;
            ensure!(
                media["type"] != "Audio"
                    && source + duration <= media["duration"].as_f64().unwrap_or(0.) + 1e-6,
                "Choose a video excerpt within the source"
            );
            ensure!(
                at + duration <= s["duration"].as_f64().unwrap_or(0.) + 1e-6,
                "A cutaway must fit within the existing sequence"
            );
            let tracks = s["videoTracks"]
                .as_array()
                .context("Missing video tracks")?;
            let top = format!("V{}", tracks.len());
            let free = tracks.len() > 1
                && tracks
                    .last()
                    .is_some_and(|t| t["locked"] != true && t["enabled"] != false)
                && !s["clips"]
                    .as_array()
                    .context("Missing clips")?
                    .iter()
                    .any(|c| {
                        c["track"] == top
                            && c["start"].as_f64().unwrap_or(0.) < at + duration
                            && c["end"].as_f64().unwrap_or(0.) > *at
                    });
            command(
                "timeline.place",
                json!({"item":item,"time":time(*at)?,"duration":positive(*duration)?,"sourceIn":time(*source)?,"video":true,"audio":false,"insert":false,"track":if free {top.as_str()} else {"new"}}),
            )
        }
        Split { at, track } => {
            if let Some(tr) = track {
                command(
                    "timeline.razor",
                    json!({"time":time(*at)?,"track":lane(tr)?}),
                )
            } else {
                command("sequence.addEditAllTracks", json!({"time":time(*at)?}))
            }
        }
        Trim {
            clip,
            edge,
            frames,
            ripple,
        } => {
            find("clips", *clip)?;
            ensure!(*frames != 0, "Zero-frame trim");
            command(
                "timeline.trim",
                json!({"clip":clip,"edge":edge,"mode":if ripple.unwrap_or(false){"ripple"}else{"regular"},"deltaFrames":frames,"linked":true}),
            )
        }
        Move { clip, at, track } => {
            find("clips", *clip)?;
            command(
                "timeline.move",
                json!({"moves":[{"clip":clip,"track":lane(track)?,"time":time(*at)?}],"linked":true,"insert":false}),
            )
        }
        Remove { clip, ripple } => {
            find("clips", *clip)?;
            command(
                "timeline.delete",
                json!({"clips":[clip],"ripple":ripple.unwrap_or(false)}),
            )
        }
        DuckTrack {
            track,
            at,
            duration,
            fade,
            reduction_db,
        } => {
            let strip = s["audioMixer"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|t| t["track"] == *track && track.starts_with('A'))
                .context("Choose the bed audio track")?;
            ensure!(
                strip["mode"] == "Read",
                "Track automation must be in Read mode"
            );
            ensure!(*fade>0. && 2.*fade<*duration && at+duration<=s["duration"].as_f64().unwrap_or(0.)+1e-6 && (0.1..=60.).contains(reduction_db),"Choose a range within the timeline, positive fades shorter than half the range and a 0.1–60 dB reduction");
            let start = time(*at)?;
            let end = time(at + duration)?;
            let keys = strip["volumeKeys"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            ensure!(
                !keys
                    .iter()
                    .any(|k| k[0].as_i64().is_some_and(|v| v > start && v < end)),
                "Volume automation already exists inside the requested duck"
            );
            let mut points: Vec<_> = keys
                .iter()
                .filter_map(|k| Some((k[0].as_i64()?, k[1].as_f64()?)))
                .collect();
            points.sort_by_key(|p| p.0);
            let baseline = |t: i64| {
                let left = points.iter().rev().find(|p| p.0 <= t);
                let right = points.iter().find(|p| p.0 >= t);
                match (left, right) {
                    (Some(a), Some(b)) if a.0 != b.0 => {
                        a.1 + (b.1 - a.1) * (t - a.0) as f64 / (b.0 - a.0) as f64
                    }
                    (Some(p), _) | (_, Some(p)) => p.1,
                    _ => strip["db"].as_f64().unwrap_or(0.),
                }
            };
            for (t, drop) in [
                (start, 0.),
                (time(at + fade)?, *reduction_db),
                (time(at + duration - fade)?, *reduction_db),
                (end, 0.),
            ] {
                let value = baseline(t) - drop;
                ensure!(
                    value >= -96.,
                    "Requested duck goes below the track fader range"
                );
                result.push(command(
                    "mixer.setKeyframe",
                    json!({"strip":track,"lane":"volume","time":t,"value":value}),
                ));
            }
            return Ok(result);
        }
        TrackLevel { track, db } => {
            let strip = s["audioMixer"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|t| t["track"] == *track && (track.starts_with('A') || track == "Mix"))
                .context("Choose an existing audio track or Mix")?;
            ensure!(
                strip["automated"] != true,
                "This strip has volume automation. Edit its keyframes in FilmCraft."
            );
            ensure!(
                (-96.0..=12.0).contains(db),
                "Track level must be between -96 and +12 dB"
            );
            command("mixer.setStrip", json!({"strip":track,"volumeDb":db}))
        }
        PlaceAudio {
            item,
            source,
            at,
            duration,
            track,
        } => {
            let media = find("media", *item)?;
            ensure!(
                source + duration <= media["duration"].as_f64().unwrap_or(0.) + 1e-6,
                "Audio range exceeds the source"
            );
            let tracks = s["audioMixer"].as_array().context("Missing audio mixer")?;
            let next = format!(
                "A{}",
                tracks
                    .iter()
                    .filter(|t| t["track"].as_str().is_some_and(|r| r.starts_with('A')))
                    .count()
                    + 1
            );
            ensure!(
                track == &next
                    || tracks
                        .iter()
                        .any(|t| track.starts_with('A') && t["track"] == *track),
                "Choose an existing audio track or the next audio track"
            );
            if track == &next {
                result.push(command("sequence.addTracks", json!({"video":0,"audio":1})));
            }
            ensure!(
                !s["clips"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|c| c["track"] == *track
                        && c["start"].as_f64().unwrap_or(0.) < at + duration - 1e-8
                        && c["end"].as_f64().unwrap_or(0.) > *at + 1e-8),
                "This audio range overlaps an existing clip on the selected track"
            );
            command(
                "timeline.place",
                json!({"item":item,"track":track,"time":time(*at)?,"sourceIn":time(*source)?,"duration":positive(*duration)?,"video":false,"audio":true}),
            )
        }
        MatchColor {
            clip,
            at,
            reference,
        } => {
            let c = find("clips", *clip)?;
            ensure!(
                crate::finishing::video(c)
                    && *at >= c["start"].as_f64().unwrap_or(0.)
                    && *at < c["end"].as_f64().unwrap_or(0.),
                "The target frame must fall inside the selected picture"
            );
            ensure!(
                s["clips"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|r| crate::finishing::video(r)
                        && r["start"].as_f64().unwrap_or(0.) <= *reference
                        && *reference < r["end"].as_f64().unwrap_or(0.)),
                "Choose a reference frame containing picture"
            );
            result.push(command("playhead.set", json!({"time":time(*at)?})));
            command(
                "lumetri.applyMatch",
                json!({"clip":clip,"referenceTime":time(*reference)?}),
            )
        }
        Gain { clip, db } => {
            ensure!(
                find("clips", *clip)?["track"]
                    .as_str()
                    .unwrap_or("")
                    .starts_with('A'),
                "Gain requires an audio clip"
            );
            ensure!((-96.0..=48.).contains(db), "Invalid gain");
            command(
                "clip.audioGain",
                json!({"clips":[clip],"db":db,"mode":"set"}),
            )
        }
        Speed {
            clip,
            percent,
            ripple,
        } => {
            find("clips", *clip)?;
            ensure!((1.0..=10000.).contains(percent), "Invalid speed percentage");
            command(
                "clip.speedDuration",
                json!({"clips":[clip],"speed":percent,"ripple":ripple.unwrap_or(true)}),
            )
        }
        Title {
            text,
            at,
            duration,
            size,
        } => {
            positive(*duration)?;
            command(
                "graphics.newText",
                json!({"text":text_ok(text)?,"time":time(*at)?,"seconds":duration,"track":1,"size":size.unwrap_or(72).clamp(1,1024),"newClip":true}),
            )
        }
        Caption { text, at, duration } => {
            time(*at)?;
            positive(*duration)?;
            if s["captionTracks"] == 0 {
                result.push(command("captions.newTrack", json!({"format":"Subtitle"})));
            }
            command(
                "captions.add",
                json!({"track":"C1","text":text_ok(text)?,"seconds":at,"durationSeconds":duration}),
            )
        }
        Marker { text, at } => command(
            "markers.add",
            json!({"target":"program","name":text_ok(text)?,"time":time(*at)?}),
        ),
        Transition {
            clip,
            edge,
            frames,
            effect,
        } => {
            let video = find("clips", *clip)?["track"]
                .as_str()
                .unwrap_or("")
                .starts_with('V');
            ensure!(*frames > 0, "Invalid transition length");
            let mut params = json!({"clip":clip,"edge":edge,"frames":frames});
            if let Some(name) = effect {
                let def = crate::finishing::definition(name)?;
                ensure!(
                    def["kind"]
                        == if video {
                            "VideoTransition"
                        } else {
                            "AudioTransition"
                        },
                    "Transition type mismatch"
                );
                params["effect"] = def["id"].clone();
            }
            command(
                if video {
                    "sequence.applyVideoTransition"
                } else {
                    "sequence.applyAudioTransition"
                },
                params,
            )
        }
        Grade { clip, controls } => {
            let c = find("clips", *clip)?;
            let def = crate::finishing::definition("lumetri")?;
            ensure!(!controls.is_empty(), "Choose a grading control");
            crate::finishing::ensure_effect(c, def, &mut result)?;
            for (key, v) in controls {
                result.push(crate::finishing::set(c, def, key, &json!(v), None)?);
            }
            return Ok(result);
        }
        Look { clip, preset } => {
            ensure!(
                crate::finishing::video(find("clips", *clip)?),
                "Looks require a video clip"
            );
            ensure!(
                crate::finishing::catalog()?["looks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|p| p["name"] == *preset),
                "Unknown look"
            );
            command("lumetri.applyPreset", json!({"clips":[clip],"name":preset}))
        }
        Effect {
            clip,
            effect,
            parameter,
            value,
            at,
        } => {
            let c = find("clips", *clip)?;
            let def = crate::finishing::definition(effect)?;
            crate::finishing::ensure_effect(c, def, &mut result)?;
            ensure!(
                parameter.is_some() == value.is_some() && (at.is_none() || parameter.is_some()),
                "Supply a parameter with its value"
            );
            if let (Some(key), Some(val)) = (parameter, value) {
                result.push(crate::finishing::set(c, def, key, val, *at)?);
            }
            ensure!(!result.is_empty(), "This effect is already in the stack");
            return Ok(result);
        }
        RemoveEffect { clip, index } => {
            let c = find("clips", *clip)?;
            ensure!(
                *index < crate::finishing::stack(c).len(),
                "Unknown effect index"
            );
            command("effects.remove", json!({"clip":clip,"index":index}))
        }
        Mask {
            clip,
            shape,
            center,
            size,
        } => {
            ensure!(
                crate::finishing::video(find("clips", *clip)?)
                    && matches!(shape.as_str(), "ellipse" | "rectangle")
                    && size.iter().all(|v| *v > 0.),
                "Choose a video clip and a positive mask size"
            );
            command(
                "masks.add",
                json!({"clip":clip,"effect":"opacity","shape":shape,"center":center,"size":size}),
            )
        }
        Format { width, height, fps } => {
            ensure!(
                (16..=16384).contains(width)
                    && (16..=16384).contains(height)
                    && (1.0..=240.0).contains(fps),
                "Invalid sequence format"
            );
            command(
                "sequence.settings",
                json!({"width":width,"height":height,"fps":fps}),
            )
        }
        Native { commands } => return crate::native::prepare(commands),
    };
    result.push(c);
    Ok(result)
}
pub fn transfer(p: &Path, out: &Path) -> Result<Value> {
    let args = json!({"path":out,"format":"xml"}).to_string();
    let info = serde_json::from_str(&cli(
        Some(p),
        None,
        &["exec", "file.exportInterchange", &args],
        None,
    )?)?;
    ensure!(fs::metadata(out)?.len() > 0, "Empty interchange export");
    Ok(info)
}

/// Confirm that the intended native object changed in the saved revision.
pub fn verify(a: &Action, before: &Value, after: &Value) -> Result<()> {
    let clips = after["clips"]
        .as_array()
        .context("Missing clip inventory")?;
    let locate_clip = |state: &Value, id: u64| {
        state["clips"]
            .as_array()
            .and_then(|rows| rows.iter().find(|c| c["id"] == id))
            .cloned()
    };
    let rate = &after["settings"]["frame_rate"];
    let frame = rate["den"].as_f64().unwrap_or(1.) / rate["num"].as_f64().unwrap_or(24.).max(1.);
    let close = |v: &Value, expected: f64| {
        v.as_f64()
            .is_some_and(|n| (n - expected).abs() <= frame + 0.000001)
    };
    let matches = match a {
        Action::DuckTrack { track, .. } => {
            let new = after["audioMixer"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|t| t["track"] == *track)
                .context("Missing ducked track")?;
            let keys = new["volumeKeys"]
                .as_array()
                .context("Missing volume automation")?;
            before["clips"] == after["clips"]
                && commands(a, before)?.iter().all(|c| {
                    keys.iter().any(|key| {
                        key[0] == c["params"]["time"]
                            && key[1]
                                .as_f64()
                                .zip(c["params"]["value"].as_f64())
                                .is_some_and(|(x, y)| (x - y).abs() < 0.01)
                    })
                })
        }
        Action::TrackLevel { track, db } => {
            before["clips"] == after["clips"]
                && after["audioMixer"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|t| {
                        t["track"] == *track
                            && t["db"].as_f64().is_some_and(|v| (v - db).abs() < 0.01)
                    })
                && before["audioMixer"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|t| t["track"] != *track)
                    .all(|t| {
                        after["audioMixer"]
                            .as_array()
                            .is_some_and(|a| a.contains(t))
                    })
        }
        Action::PlaceAudio {
            item,
            source,
            at,
            duration,
            track,
        } => {
            let old = before["clips"]
                .as_array()
                .context("Missing original clips")?;
            let ids: std::collections::HashMap<_, _> = clips
                .iter()
                .filter_map(|c| Some((c["id"].as_u64()?, c)))
                .collect();
            clips.len() == old.len() + 1
                && old
                    .iter()
                    .all(|c| c["id"].as_u64().and_then(|id| ids.get(&id).copied()) == Some(c))
                && clips.iter().any(|c| {
                    c["item"] == *item
                        && c["track"] == *track
                        && close(&c["start"], *at)
                        && close(&c["sourceIn"], *source)
                        && close(&c["end"], at + duration)
                })
        }
        Action::MatchColor { clip, .. } => {
            let old = crate::finishing::clip(before, *clip)?;
            let new = crate::finishing::clip(after, *clip)?;
            let original_clips = before["clips"]
                .as_array()
                .context("Missing original clips")?;
            let mut expected = old.clone();
            expected["effects"] = new["effects"].clone();
            crate::finishing::installed(new, "lumetri").is_some()
                && old["effects"] != new["effects"]
                && expected == *new
                && before["duration"] == after["duration"]
                && original_clips.len() == clips.len()
                && original_clips
                    .iter()
                    .zip(clips)
                    .all(|(a, b)| a["id"] == b["id"] && (a["id"] == *clip || a == b))
        }
        Action::Grade { clip, controls } => {
            crate::finishing::installed(crate::finishing::clip(after, *clip)?, "lumetri")
                .is_some_and(|e| {
                    controls.iter().all(|(k, v)| {
                        crate::finishing::num_read(e, k).is_some_and(|n| (n - v).abs() < 0.002)
                    })
                })
        }
        Action::Look { clip, .. } => {
            crate::finishing::installed(crate::finishing::clip(after, *clip)?, "lumetri").is_some()
                && crate::finishing::clip(before, *clip)?["effects"]
                    != crate::finishing::clip(after, *clip)?["effects"]
        }
        Action::Effect {
            clip,
            effect,
            parameter,
            value,
            at,
        } => {
            let id = crate::finishing::definition(effect)?["id"]
                .as_str()
                .unwrap_or("");
            crate::finishing::installed(crate::finishing::clip(after, *clip)?, id).is_some_and(
                |e| match (parameter, value) {
                    (Some(k), Some(_)) if at.is_some() => {
                        e["params"][k]["keyframes"].as_u64().unwrap_or(0) > 0
                    }
                    (Some(k), Some(v)) if v.is_number() => crate::finishing::num_read(e, k)
                        .is_some_and(|n| (n - v.as_f64().unwrap()).abs() < 0.002),
                    (Some(k), _) => e["params"].get(k).is_some(),
                    _ => true,
                },
            )
        }
        Action::RemoveEffect { clip, .. } => {
            crate::finishing::stack(crate::finishing::clip(after, *clip)?).len() + 1
                == crate::finishing::stack(crate::finishing::clip(before, *clip)?).len()
        }
        Action::Mask { clip, .. } => {
            crate::finishing::installed(crate::finishing::clip(after, *clip)?, "opacity")
                .and_then(|e| e["masks"].as_u64())
                .unwrap_or(0)
                > crate::finishing::installed(crate::finishing::clip(before, *clip)?, "opacity")
                    .and_then(|e| e["masks"].as_u64())
                    .unwrap_or(0)
        }
        Action::Marker { text, at } => after["markers"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|r| r["text"] == *text && close(&r["at"], *at))
        }),
        Action::Caption { text, at, duration } => {
            after["captions"].as_array().is_some_and(|rows| {
                rows.iter().any(|r| {
                    r["text"] == *text
                        && (sec(&r["start"]) - at).abs() <= frame
                        && (sec(&r["end"]) - at - duration).abs() <= frame
                })
            })
        }
        Action::ReplacePicture { clip, item, source } => {
            let old = crate::finishing::clip(before, *clip)?;
            let new = crate::finishing::clip(after, *clip)?;
            let span =
                old["sourceOut"].as_f64().unwrap_or(0.) - old["sourceIn"].as_f64().unwrap_or(0.);
            let old_clips = before["clips"]
                .as_array()
                .context("Missing original clips")?;
            let by_id: std::collections::HashMap<_, _> = clips
                .iter()
                .filter_map(|c| Some((c["id"].as_u64()?, c)))
                .collect();
            old_clips.len() == clips.len()
                && old_clips
                    .iter()
                    .filter(|c| c["id"] != *clip)
                    .all(|c| c["id"].as_u64().and_then(|id| by_id.get(&id).copied()) == Some(c))
                && new["item"] == *item
                && close(&new["sourceIn"], *source)
                && close(&new["sourceOut"], *source + span)
                && [
                    "start", "end", "track", "effects", "speed", "reverse", "link",
                ]
                .iter()
                .all(|key| new[key] == old[key])
                && before["duration"] == after["duration"]
        }
        Action::Cutaway {
            item,
            at,
            source,
            duration,
        } => {
            let old = before["clips"]
                .as_array()
                .context("Missing original clips")?;
            let by_id: std::collections::HashMap<_, _> = clips
                .iter()
                .filter_map(|c| Some((c["id"].as_u64()?, c)))
                .collect();
            let added = clips
                .iter()
                .filter(|c| c["item"] == *item && close(&c["start"], *at));
            clips.len() == old.len() + 1
                && old
                    .iter()
                    .all(|c| c["id"].as_u64().and_then(|id| by_id.get(&id).copied()) == Some(c))
                && before["duration"] == after["duration"]
                && added.into_iter().any(|c| {
                    !old.iter().any(|r| r["id"] == c["id"])
                        && c["track"]
                            .as_str()
                            .is_some_and(|t| t.starts_with('V') && t != "V1")
                        && close(&c["start"], *at)
                        && close(&c["end"], at + duration)
                        && close(&c["sourceIn"], *source)
                        && close(&c["sourceOut"], source + duration)
                })
        }
        Action::Place {
            item,
            at,
            source,
            duration,
            track,
            ..
        } => clips.iter().any(|c| {
            c["item"] == *item
                && close(&c["start"], *at)
                && close(&c["sourceIn"], source.unwrap_or(0.0))
                && track.as_ref().is_none_or(|t| c["track"] == *t)
                && close(&c["end"], at + duration)
        }),
        Action::Move { clip, at, track } => locate_clip(after, *clip)
            .is_some_and(|c| c["track"] == *track && close(&c["start"], *at)),
        Action::Remove { clip, .. } => locate_clip(after, *clip).is_none(),
        Action::Gain { clip, db } => locate_clip(after, *clip)
            .and_then(|c| c["gainDb"].as_f64())
            .is_some_and(|n| (n - db).abs() < 0.02),
        Action::Speed { clip, percent, .. } => locate_clip(after, *clip)
            .and_then(|c| c["speed"].as_f64())
            .is_some_and(|n| (n - percent / 100.).abs() < 0.001),
        Action::Format { width, height, fps } => {
            after["settings"]["width"] == *width
                && after["settings"]["height"] == *height
                && (1.0 / frame - fps).abs() < 0.01
        }
        Action::Transition { .. } => after["transitions"] != before["transitions"],
        Action::Split { at, track } => {
            clips.len() > before["clips"].as_array().map_or(0, Vec::len)
                && clips.iter().any(|c| {
                    close(&c["start"], *at) && track.as_ref().is_none_or(|t| c["track"] == *t)
                })
        }
        Action::Trim { clip, .. } => locate_clip(after, *clip) != locate_clip(before, *clip),
        // Each command reported success, and the session checks that the project changed.
        Action::Native { .. } => true,
        Action::Title { at, duration, .. } => clips.iter().any(|c| {
            close(&c["start"], *at)
                && close(&c["end"], at + duration)
                && c["id"]
                    .as_u64()
                    .is_some_and(|id| locate_clip(before, id).is_none())
        }),
    };
    ensure!(matches,"FilmCraft readback did not confirm the requested action. The previous revision is still active.");
    Ok(())
}
