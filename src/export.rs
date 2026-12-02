//! Final export. The editor that owns the timeline renders it: FilmCraft projects go through
//! FilmCraft's encoder, Resolve projects through Resolve's Deliver render queue. Neither path
//! calls the other editor. Every export is recorded in the project so that a failed or
//! cancelled one can be retried after the project is reopened.
use crate::{
    agent::emit,
    editor,
    project::{now, uid, Session},
    resolve,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub preset: String,
    pub dir: PathBuf,
    pub name: String,
    /// h264, hevc, prores, dnxhr or wav.
    pub codec: String,
    #[serde(default)]
    pub profile: Option<String>,
    /// Resolve only: one of the codec names Resolve lists, and its container.
    #[serde(default)]
    pub exact_codec: Option<String>,
    #[serde(default)]
    pub container: Option<String>,
    #[serde(default)]
    pub start: Option<f64>,
    #[serde(default)]
    pub end: Option<f64>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub fps: Option<f64>,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    /// Resolve's named quality (Best, High, …) when no bitrate is given.
    #[serde(default)]
    pub quality: Option<String>,
    #[serde(default = "yes")]
    pub audio: bool,
    #[serde(default)]
    pub audio_codec: Option<String>,
    #[serde(default)]
    pub audio_kbps: Option<u32>,
    #[serde(default)]
    pub audio_rate: Option<u32>,
    #[serde(default)]
    pub audio_bits: Option<u8>,
    /// "full" renders from the original media. "proxy" must be asked for.
    #[serde(default = "full")]
    pub source: String,
    /// "off" or "auto".
    #[serde(default = "off")]
    pub hardware: String,
}
fn yes() -> bool {
    true
}
fn full() -> String {
    "full".into()
}
fn off() -> String {
    "off".into()
}

pub fn cancel_file(session: &Path) -> PathBuf {
    session.join("export.cancel")
}
fn even(n: f64) -> u32 {
    ((n / 2.).round() as u32).max(8) * 2
}
/// Enough bits that fine texture survives: about 0.24 bits per pixel for H.264 and 0.15 for
/// HEVC, which is 60 Mb/s for 3840×2160 at 30 fps. An export is never left to an encoder default.
pub fn bitrate(codec: &str, width: u32, height: u32, fps: f64) -> u32 {
    let per_pixel = if codec == "hevc" { 0.15 } else { 0.24 };
    let kbps = width as f64 * height as f64 * fps.clamp(12., 120.) * per_pixel / 1000.;
    let step = if kbps >= 10_000. { 1000. } else { 500. };
    ((kbps / step).round() as u32 * step as u32).clamp(2000, 400_000)
}
/// The 4K frame with the timeline's own shape.
fn uhd(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (3840, 2160);
    }
    let scale = (3840. / width as f64).min(3840. / height as f64).min(if width >= height { 2160. / height as f64 } else { 2160. / width as f64 });
    (even(width as f64 * scale), even(height as f64 * scale))
}
fn safe_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') { c } else { '_' })
        .collect();
    let clean = clean.trim().trim_matches('.').to_owned();
    if clean.is_empty() { "export".into() } else { clean.chars().take(80).collect() }
}

struct Frame {
    width: u32,
    height: u32,
    fps: f64,
    duration: f64,
}
fn frame(timeline: &Value) -> Frame {
    let rate = &timeline["settings"]["frame_rate"];
    Frame {
        width: timeline["settings"]["width"].as_u64().unwrap_or(0) as u32,
        height: timeline["settings"]["height"].as_u64().unwrap_or(0) as u32,
        fps: rate["num"].as_f64().unwrap_or(24.) / rate["den"].as_f64().unwrap_or(1.).max(1e-9),
        duration: timeline["duration"].as_f64().unwrap_or(0.),
    }
}
fn presets(f: &Frame, s: &Session, master: (&str, &str, &str), codecs: &[Value]) -> Vec<Value> {
    let available = |id: &str| codecs.iter().find(|c| c["id"] == id).map(|c| (c["available"] == true, c["reason"].as_str().unwrap_or("").to_owned())).unwrap_or((false, "Not offered by this editor.".into()));
    let (w4, h4) = uhd(f.width, f.height);
    let dir = s.dir.join("outputs");
    let name = safe_name(&s.d.name);
    let base = |preset: &str, codec: &str| json!({"preset":preset,"dir":dir,"name":name,"codec":codec,"audio":true,"source":"full","hardware":"off"});
    let mut web = base("web4k", "h264");
    web["width"] = json!(w4);
    web["height"] = json!(h4);
    // Never below 60 Mb/s for the 4K preset: fine stone and foliage detail softens under that.
    let web_rate = bitrate("h264", w4, h4, f.fps).max(60_000);
    web["bitrateKbps"] = json!(web_rate);
    web["audioCodec"] = json!("aac");
    web["audioKbps"] = json!(320);
    web["audioRate"] = json!(48000);
    let mut mastering = base("master", master.0);
    mastering["profile"] = json!(master.1);
    mastering["audioCodec"] = json!("pcm");
    mastering["audioBits"] = json!(24);
    mastering["audioRate"] = json!(48000);
    let mut matched = base("match", "h264");
    matched["bitrateKbps"] = json!(bitrate("h264", f.width.max(16), f.height.max(16), f.fps));
    matched["audioCodec"] = json!("aac");
    matched["audioKbps"] = json!(320);
    let mut mix = base("audio", "wav");
    mix["audioCodec"] = json!("pcm");
    mix["audioBits"] = json!(24);
    let row = |id: &str, label: String, settings: Value| {
        let (ok, reason) = available(settings["codec"].as_str().unwrap_or(""));
        json!({"id":id,"label":label,"available":ok,"reason":reason,"settings":settings})
    };
    vec![
        row("web4k", format!("High-quality 4K MP4 · H.264 {w4}×{h4}, {} Mb/s", web_rate / 1000), web),
        row("master", format!("Mastering · {}", master.2), mastering),
        row("match", "Timeline size MP4 · H.264".into(), matched),
        row("audio", "Audio mix · WAV 24-bit".into(), mix),
    ]
}

/// What the export dialog can offer for this project on this installation.
pub fn options(s: &mut Session) -> Result<Value> {
    // Nothing can be rendering while this process holds the project.
    let mut changed = false;
    for e in s.d.exports.iter_mut().filter(|e| e["status"] == "rendering") {
        // A render that was cut off leaves an unplayable part-file behind.
        if let Some(partial) = e["partial"].as_str() {
            let _ = fs::remove_file(partial);
        }
        e["status"] = json!("interrupted");
        e["error"] = json!("Rillframe closed before this export finished.");
        changed = true;
    }
    if changed {
        s.save()?;
    }
    if s.d.is_resolve() {
        return resolve_options(s);
    }
    let timeline = editor::inspect(&s.current())?;
    let f = frame(&timeline);
    let formats: Vec<Value> = serde_json::from_str(&editor::cli(None, None, &["exec", "export.formats"], None)?)?;
    let has = |id: &str| formats.iter().any(|x| x["id"] == id && x["available"] == true);
    let codec = |id: &str, label: &str, profiles: Value| {
        json!({"id":id,"label":label,"available":has(id),"profiles":profiles,
            "reason":if has(id) { String::new() } else { format!("This FilmCraft installation has no {} encoder.", label.split(" · ").next().unwrap_or(label)) }})
    };
    let codecs = vec![
        codec("h264", "H.264 · MP4", json!([])),
        codec("hevc", "HEVC · MP4", json!([])),
        codec("prores", "Apple ProRes · MOV", json!(["hq", "standard", "lt", "4444", "4444xq", "proxy"])),
        codec("dnxhr", "Avid DNxHR · MOV", json!(["hqx", "hq", "sq", "lb"])),
        codec("wav", "Audio only · WAV", json!([])),
    ];
    let master = if has("prores") { ("prores", "hq", "Apple ProRes 422 HQ, 24-bit PCM") } else { ("dnxhr", "hqx", "Avid DNxHR HQX, 24-bit PCM") };
    Ok(json!({"editor":"filmcraft","timeline":{"width":f.width,"height":f.height,"fps":f.fps,"duration":f.duration,"name":timeline["name"]},
        "codecs":codecs,"presets":presets(&f, s, master, &codecs),
        "controls":{"resolution":true,"fps":true,"bitrate":true,"quality":false,"hardware":true,"audioCodecs":["aac","pcm"],
            "proxy":{"available":false,"reason":"FilmCraft always renders exports from the original source files, even when proxies are attached and switched on for editing."}},
        "notes":["Rendered by FilmCraft from the full-resolution source media.","With a bitrate, FilmCraft encodes in two passes so the file really reaches it; with the bitrate left empty it encodes at constant high quality.","Hardware encoding is used only when you choose it and FilmCraft finds a supported encoder; otherwise FilmCraft reports the fallback."],
        "guided":false,"exports":s.recent_exports()}))
}

fn deliver_steps(set: &Settings, timeline: &str, reason: &str) -> Vec<String> {
    let mut steps = vec![reason.to_owned(), format!("In DaVinci Resolve open the Deliver page with the timeline “{timeline}”.")];
    steps.push(match (set.start, set.end) {
        (None, None) => "Render: Entire Timeline.".into(),
        (a, b) => format!("Render: In/Out Range, from {:.2}s to {}.", a.unwrap_or(0.), b.map(|e| format!("{e:.2}s")).unwrap_or("the end".into())),
    });
    let codec = match set.codec.as_str() {
        "h264" => "Format MP4, Codec H.264",
        "hevc" => "Format MP4, Codec H.265",
        "prores" => "Format QuickTime, Codec Apple ProRes (422 HQ for a master)",
        "dnxhr" => "Format QuickTime, Codec DNxHR (HQX for a master)",
        _ => "Audio only: Format Wave",
    };
    steps.push(format!("Video: {codec}{}{}.",
        set.width.zip(set.height).map(|(w, h)| format!(", Resolution {w}×{h}")).unwrap_or(", Resolution as the timeline".into()),
        set.fps.map(|f| format!(", Frame rate {f}")).unwrap_or_default()));
    if let Some(k) = set.bitrate_kbps {
        steps.push(format!("Quality: Restrict to {k} Kb/s."));
    }
    if set.audio {
        steps.push(format!("Audio: Codec {}.", if set.audio_codec.as_deref() == Some("aac") { "AAC" } else { "Linear PCM, 24 bit" }));
    }
    steps.push(if set.source == "proxy" {
        "Advanced Settings: tick “Use proxy media” (or “Use optimized media”). This is the only place the choice can be made; scripts cannot set it.".into()
    } else {
        "Advanced Settings: leave “Use proxy media”, “Use optimized media” and “Use render cached images” unticked so the render reads the camera originals.".into()
    });
    steps.push(format!("File: name “{}”, location {}. Choose Add to Render Queue, then Render All.", set.name, set.dir.display()));
    steps
}

fn resolve_options(s: &mut Session) -> Result<Value> {
    let connected = resolve::alive() && resolve::bridge_version() >= 2;
    let (view, caps) = if connected {
        (resolve::attach(s, false)?, resolve::one(json!({"op":"capabilities"}))?)
    } else {
        (s.d.resolve["view"].clone(), Value::Null)
    };
    let timeline = resolve::desk(&view);
    let f = frame(&timeline);
    let all: Vec<(String, String, String)> = caps["formats"].as_object().into_iter().flatten()
        .flat_map(|(ext, row)| row["codecs"].as_object().into_iter().flatten().map(move |(label, name)| (ext.clone(), label.clone(), name.as_str().unwrap_or("").to_owned())))
        .collect();
    let plain = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_uppercase();
    let offers = |key: &str| all.iter().any(|(_, label, name)| plain(&format!("{name}{label}")).contains(key));
    let scripted = caps["render"] == true;
    let why = |label: &str| {
        if !connected { "Connect Resolve to see what it can encode.".to_owned() }
        else if !scripted { caps["renderProblem"].as_str().unwrap_or("Render scripting is unavailable.").to_owned() }
        else { format!("This Resolve ({}) does not offer {label}.", caps["product"].as_str().unwrap_or("edition unknown")) }
    };
    let codec = |id: &str, key: &str, label: &str| {
        let ok = scripted && (id == "wav" || offers(key));
        json!({"id":id,"label":label,"available":ok,"profiles":[],"reason":if ok { String::new() } else { why(label) }})
    };
    let codecs = vec![
        codec("h264", "H264", "H.264 · MP4"),
        codec("hevc", "H265", "H.265 · MP4"),
        codec("prores", "PRORES", "Apple ProRes · QuickTime"),
        codec("dnxhr", "DNXHR", "DNxHR · QuickTime"),
    ];
    let master = if offers("PRORES") || !offers("DNXHR") { ("prores", "422HQ", "Apple ProRes 422 HQ, 24-bit PCM") } else { ("dnxhr", "HQX", "DNxHR HQX, 24-bit PCM") };
    let mut list = presets(&f, s, master, &codecs);
    list.retain(|p| p["id"] != "audio");
    let hardware = all.iter().any(|(_, label, name)| ["NVIDIA", "AMD", "INTEL", "QSV"].iter().any(|t| plain(&format!("{name}{label}")).contains(t)));
    let mut notes = vec![
        "Rendered by DaVinci Resolve through its Deliver render queue. FilmCraft is not involved.".to_owned(),
        "Resolve reads the camera originals unless “Use proxy media” or “Use optimized media” is ticked in Deliver’s Advanced Settings. Scripts cannot read or change those boxes, so a proxy export is done by hand on the Deliver page.".to_owned(),
    ];
    if connected && caps["edition"] != "studio" && cfg!(target_os = "linux") {
        notes.push("Free Resolve on Linux has no H.264, H.265 or AAC encoder; use the mastering preset.".to_owned());
    }
    let guidance = if !connected {
        "Resolve is not connected, so Rillframe cannot queue the render. Start Workspace → Scripts → Rillframe Bridge in Resolve, or render on the Deliver page."
    } else if !scripted {
        "This Resolve does not accept render scripting. Rillframe opens the Deliver page and lists the settings to enter."
    } else {
        ""
    };
    Ok(json!({"editor":"resolve","timeline":{"width":f.width,"height":f.height,"fps":f.fps,"duration":f.duration,"name":timeline["name"]},
        "codecs":codecs,"presets":list,
        "exact":all.iter().map(|(ext, label, name)| json!({"container":ext,"label":label,"codec":name})).collect::<Vec<_>>(),
        "product":caps["product"],"version":caps["version"],"edition":caps["edition"],
        "controls":{"resolution":true,"fps":false,"bitrate":true,"quality":true,"hardware":hardware,"audioCodecs":["pcm","aac"],
            "proxy":{"available":true,"guided":true,"reason":"Proxy or optimized-media export is done by hand on Resolve’s Deliver page; Rillframe lists the steps."}},
        "notes":notes,"guided":!scripted,"guidance":guidance,"exports":s.recent_exports()}))
}

/// Memory the system can still hand out, in megabytes.
#[cfg(target_os = "linux")]
fn free_memory_mb() -> Option<u64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let row = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
    Some(row.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
}
#[cfg(windows)]
fn free_memory_mb() -> Option<u64> {
    #[repr(C)]
    struct Status {
        length: u32,
        load: u32,
        total: u64,
        available: u64,
        rest: [u64; 5],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(status: *mut Status) -> i32;
    }
    let mut status = Status { length: std::mem::size_of::<Status>() as u32, load: 0, total: 0, available: 0, rest: [0; 5] };
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.available / 1_048_576)
}
#[cfg(not(any(target_os = "linux", windows)))]
fn free_memory_mb() -> Option<u64> {
    None
}
/// FilmCraft's render holds several frames per worker thread. Measured on 3840×2160 H.264:
/// about 3.7 GB with two threads and over 5 GB with eight, which is more than a small machine has.
/// Returns how many threads fit in the free memory, and the megabytes that many will need.
fn render_threads(width: u32, height: u32, free_mb: u64) -> (usize, u64) {
    let megapixels = width as f64 * height as f64 / 1e6;
    // Fitted to measured peaks: 1080p on 8 threads 2.1 GB, 2160p on 2 threads 3.65 GB.
    let need = |threads: usize| (940. + megapixels * (250. + 39. * threads as f64)) as u64;
    let cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let budget = free_mb * 4 / 5;
    let fit = (1..=cores).rev().find(|t| need(*t) <= budget).unwrap_or(1);
    (fit, need(fit))
}

/// The whole file's bitrate, from its size and length: what the viewer actually gets.
fn measured_kbps(path: &Path, seconds: f64) -> Option<u64> {
    let bytes = fs::metadata(path).ok()?.len();
    (seconds > 0.).then(|| (bytes as f64 * 8. / seconds / 1000.).round() as u64)
}

enum Outcome {
    Done(Value),
    Cancelled,
    Guided(Vec<String>),
}

fn progress(fraction: f64, label: &str) {
    println!("{}", json!({"event":label,"progress":fraction.clamp(0., 1.)}));
}

fn filmcraft(s: &Session, set: &Settings, out: &Path, cancel: &Path) -> Result<Outcome> {
    ensure!(set.source != "proxy", "FilmCraft renders exports from the original source files; it has no proxy export.");
    let project = s.current();
    let timeline = editor::inspect(&project)?;
    let f = frame(&timeline);
    ensure!(f.duration > 0., "The timeline is empty");
    let video = set.codec != "wav";
    let mut flat = json!({"format":set.codec,"audio":set.audio});
    if video {
        flat["hardwareEncoding"] = json!(if set.hardware == "auto" { "auto" } else { "off" });
        if let (Some(w), Some(h)) = (set.width, set.height) {
            ensure!((16..=16384).contains(&w) && (16..=16384).contains(&h), "Invalid frame size");
            flat["width"] = json!(w);
            flat["height"] = json!(h);
        }
        if let Some(fps) = set.fps {
            ensure!((1.0..=240.).contains(&fps), "Invalid frame rate");
            flat["fps"] = json!(fps);
        }
        match set.codec.as_str() {
            "h264" | "hevc" => {
                let (w, h) = (set.width.unwrap_or(f.width), set.height.unwrap_or(f.height));
                flat["bitrateKbps"] = json!(set.bitrate_kbps.unwrap_or_else(|| bitrate(&set.codec, w, h, set.fps.unwrap_or(f.fps))));
                // FilmCraft's one-pass VBR and CBR treat the bitrate as a ceiling: asked for 15 Mb/s
                // at 1080p they wrote 4.9 Mb/s and smeared fine texture, which is what softened the
                // earlier 4K export. Two-pass holds the target; with no target, constant quality.
                flat["bitrateMode"] = json!(if set.bitrate_kbps.is_some() { "vbr2Pass" } else { "crf" });
                if set.bitrate_kbps.is_none() {
                    flat["crf"] = json!(if set.codec == "hevc" { 19 } else { 17 });
                }
                if set.codec == "h264" {
                    flat["h264Profile"] = json!("high");
                }
            }
            "prores" => flat["proresProfile"] = json!(set.profile.as_deref().unwrap_or("hq").to_lowercase().replace("422", "")),
            "dnxhr" => flat["dnxProfile"] = json!(set.profile.as_deref().unwrap_or("hqx").to_lowercase()),
            _ => bail!("Unknown export codec"),
        }
    }
    if let Some(codec) = &set.audio_codec {
        flat["audioCodec"] = json!(if codec == "aac" && video { "aac" } else { "pcm" });
    }
    let mut range = json!({});
    if set.start.is_some() || set.end.is_some() {
        let (a, b) = (set.start.unwrap_or(0.), set.end.unwrap_or(f.duration).min(f.duration));
        ensure!(a >= 0. && b > a, "The export range is empty");
        range = json!({"range":"custom","startSeconds":a,"endSeconds":b});
    }
    // Hardware encoders work in one pass. Try a few frames first: if this installation's hardware
    // encoder takes them, the export uses it; if not, the software encoder runs in two passes,
    // because its one-pass mode undershoots the bitrate.
    let mut hardware_note = None;
    if video && set.hardware == "auto" && matches!(set.codec.as_str(), "h264" | "hevc") && set.bitrate_kbps.is_some() {
        let scratch = tempfile::tempdir()?;
        let sample = scratch.path().join("probe.mp4");
        let at = set.start.unwrap_or(0.).min((f.duration - 0.25).max(0.));
        let mut probe = flat.clone();
        probe["bitrateMode"] = json!("vbr1Pass");
        probe["path"] = json!(sample);
        probe["audio"] = json!(false);
        probe["range"] = json!("custom");
        probe["startSeconds"] = json!(at);
        probe["endSeconds"] = json!((at + 0.2).min(f.duration));
        probe["wait"] = json!(true);
        let tried: Value = editor::cli(Some(&project), None, &["exec", "file.exportMedia", &probe.to_string()], None)
            .ok()
            .and_then(|t| t.lines().rev().find_map(|l| serde_json::from_str(l).ok()))
            .unwrap_or_default();
        let encoder = tried["result"]["encoder"].as_str().unwrap_or("software");
        if encoder != "software" {
            flat["bitrateMode"] = json!("vbr1Pass");
        } else {
            flat["hardwareEncoding"] = json!("off");
            hardware_note = Some(tried["result"]["warnings"].as_array().and_then(|w| w.first()).and_then(Value::as_str)
                .unwrap_or("hardware encoding is not available on this installation; the software H.264 encoder ran").to_owned());
        }
    }
    let mut ask = flat.clone();
    for (k, v) in range.as_object().unwrap() {
        ask[k] = v.clone();
    }
    let resolved: Value = serde_json::from_str(&editor::cli(Some(&project), None, &["exec", "export.resolve", &ask.to_string()], None)?)
        .context("FilmCraft did not accept these export settings")?;
    let mut settings = resolved["settings"].clone();
    ensure!(settings.is_object(), "FilmCraft did not return export settings");
    if let Some(k) = set.audio_kbps {
        settings["audio"]["bitrate_kbps"] = json!(k);
    }
    if let Some(r) = set.audio_rate {
        settings["audio"]["sample_rate"] = json!(r);
    }
    if let Some(b) = set.audio_bits.filter(|_| set.audio_codec.as_deref() != Some("aac")) {
        settings["audio"]["bits"] = json!(b);
    }
    if let Some(k) = settings["bitrateKbps"].as_u64().filter(|_| matches!(set.codec.as_str(), "h264" | "hevc")) {
        settings["maxBitrateKbps"] = json!(k * 5 / 4);
    }
    // Keep the render inside the memory this computer has free, rather than be stopped part-way.
    let (out_w, out_h) = (set.width.unwrap_or(f.width), set.height.unwrap_or(f.height));
    let cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let mut memory_note = None;
    let free = free_memory_mb();
    if let Some(free_mb) = free.filter(|_| video) {
        let (threads, need) = render_threads(out_w.max(f.width), out_h.max(f.height), free_mb);
        if threads < cores {
            settings["maxThreads"] = json!(threads);
            memory_note = Some(format!(
                "Rendered on {threads} of {cores} processor threads because {:.1} GB of memory was free and this frame size needs about {:.1} GB that way. Closing other applications makes large exports faster.",
                free_mb as f64 / 1024., need as f64 / 1024.));
        }
    }
    let mut params = json!({"path":out,"settings":settings,"wait":true});
    for (k, v) in range.as_object().unwrap() {
        params[k] = v.clone();
    }
    let estimate = resolved["summary"]["estimated_bytes"].as_f64().unwrap_or(0.);
    let exe = editor::locate("filmcraft-cli").context("FilmCraft CLI was not found. Set FILMCRAFT_CLI_PATH to its executable.")?;
    let (mut stdout, mut stderr) = (tempfile::tempfile()?, tempfile::tempfile()?);
    let mut child = editor::hidden(&exe)
        .arg("--compact")
        .arg("--project")
        .arg(&project)
        .args(["exec", "file.exportMedia", &params.to_string()])
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()?;
    let started = Instant::now();
    let mut shown: f64 = -1.;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if cancel.exists() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(out);
            return Ok(Outcome::Cancelled);
        }
        if estimate > 0. {
            // The file only starts to grow once the encoder writes; a two-pass encode analyses first.
            let written = fs::metadata(out).map(|m| m.len()).unwrap_or(0) as f64;
            let done = (written / estimate).min(0.99);
            if written == 0. && shown < 0. && started.elapsed().as_secs() >= 3 {
                shown = 0.;
                progress(0., "Rendering in FilmCraft · analysing the picture before encoding");
            } else if done - shown.max(0.) >= 0.01 {
                shown = done;
                progress(done, &format!("Rendering in FilmCraft · {:.0}%", done * 100.));
            }
        }
        thread::sleep(Duration::from_millis(150));
    };
    let read = |f: &mut fs::File| -> Result<String> {
        f.rewind()?;
        let mut t = String::new();
        f.read_to_string(&mut t)?;
        Ok(t)
    };
    let (text, errors) = (read(&mut stdout)?, read(&mut stderr)?);
    let report: Value = text.lines().rev().find_map(|l| serde_json::from_str(l).ok()).unwrap_or_default();
    let offline: Vec<&str> = report["offlineMedia"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str().or(m.as_str())).collect();
    if !status.success() || !offline.is_empty() {
        let _ = fs::remove_file(out);
        if !offline.is_empty() {
            bail!("Source media is offline, so FilmCraft would have rendered placeholder frames: {}. Relink it and export again.", offline.join(", "));
        }
        if status.code().is_none() {
            // Ended by the system rather than by FilmCraft itself.
            bail!("FilmCraft was stopped by the system during the render, most likely because the computer ran out of memory{}. Close other applications or export at a smaller frame size, then retry.",
                free.map(|m| format!(" ({:.1} GB was free when it started)", m as f64 / 1024.)).unwrap_or_default());
        }
        bail!("FilmCraft: {}", report["error"].as_str().map(str::to_owned).unwrap_or_else(|| if errors.trim().is_empty() { format!("export failed ({status})") } else { errors.trim().to_owned() }));
    }
    ensure!(fs::metadata(out).map(|m| m.len()).unwrap_or(0) > 0, "FilmCraft wrote an empty file");
    let result = &report["result"];
    let mut fallback: Vec<Value> = vec![];
    for list in [&result["warnings"], &report["warnings"], &resolved["warnings"]] {
        fallback.extend(list.as_array().into_iter().flatten().cloned());
    }
    fallback.extend(hardware_note.map(Value::from));
    fallback.extend(memory_note.map(Value::from));
    let length = resolved["range"]["seconds"].as_f64().unwrap_or(f.duration);
    let measured = measured_kbps(out, length);
    if let (Some(target), Some(got)) = (settings["bitrateKbps"].as_u64().filter(|_| set.bitrate_kbps.is_some()), measured) {
        if (got as f64) < target as f64 * 0.7 {
            fallback.push(json!(format!("The file measures {:.1} Mb/s against a target of {:.1} Mb/s, so fine detail may be softer than intended.", got as f64 / 1000., target as f64 / 1000.)));
        }
    }
    progress(1., "Render finished");
    Ok(Outcome::Done(json!({"path":out,"bytes":result["bytes"],"encoder":result["encoder"],"frames":result["frames"],
        "seconds":started.elapsed().as_secs_f64(),"container":out.extension().and_then(|e| e.to_str()),
        "codec":set.codec,"summary":resolved["summary"],"fallback":fallback,"source":"Original source media",
        "measuredKbps":measured,"rateControl":settings["bitrateMode"]})))
}

fn deliver(s: &mut Session, set: &Settings, cancel: &Path) -> Result<Outcome> {
    let timeline = s.d.resolve["timeline"].as_str().unwrap_or("the timeline").to_owned();
    if !(resolve::alive() && resolve::bridge_version() >= 2) {
        return Ok(Outcome::Guided(deliver_steps(set, &timeline, "Resolve is not connected, so the render is set up by hand in Resolve.")));
    }
    let view = resolve::attach(s, false)?;
    let timeline = view["timeline"].as_str().context("The Resolve project has no timeline to export")?.to_owned();
    let caps = resolve::one(json!({"op":"capabilities"}))?;
    let guided = |reason: &str| {
        let _ = resolve::one(json!({"op":"page","name":"deliver"}));
        Ok(Outcome::Guided(deliver_steps(set, &timeline, reason)))
    };
    if set.source == "proxy" {
        return guided("Resolve chooses proxy or optimized media with a tick box that scripts cannot reach, so this export is set up by hand.");
    }
    if caps["render"] != true {
        return guided(caps["renderProblem"].as_str().unwrap_or("This Resolve does not accept render scripting, so the render is set up by hand."));
    }
    ensure!(set.codec != "wav", "Audio-only export of a Resolve timeline is done on Resolve's Deliver page.");
    let mut op = json!({"op":"render_start","dir":set.dir,"name":set.name,"family":set.codec,"hardware":set.hardware,"audio":set.audio});
    let optional = [
        ("profile", json!(set.profile)), ("codec", json!(set.exact_codec)), ("container", json!(set.container)),
        ("start", json!(set.start)), ("end", json!(set.end)), ("width", json!(set.width)), ("height", json!(set.height)),
        ("fps", json!(set.fps)), ("bitrateKbps", json!(set.bitrate_kbps)), ("quality", json!(set.quality)),
        ("audioCodec", json!(set.audio_codec.as_deref().map(|c| if c == "aac" { "aac" } else { "LinearPCM" }))),
        ("audioBits", json!(set.audio_bits)), ("audioRate", json!(set.audio_rate)),
    ];
    for (key, value) in optional {
        if !value.is_null() {
            op[key] = value;
        }
    }
    if matches!(set.codec.as_str(), "h264" | "hevc") && set.bitrate_kbps.is_none() && set.quality.is_none() {
        // Resolve's "automatic" quality is what produced soft 4K files; always state a bitrate.
        let (w, h) = (set.width.unwrap_or(view["width"].as_u64().unwrap_or(1920) as u32), set.height.unwrap_or(view["height"].as_u64().unwrap_or(1080) as u32));
        op["bitrateKbps"] = json!(bitrate(&set.codec, w, h, view["fps"].as_f64().unwrap_or(24.)));
    }
    let asked_kbps = op["bitrateKbps"].as_u64();
    let started = Instant::now();
    let job = resolve::one(op)?;
    let id = job["job"].clone();
    let mut shown = -1.;
    let end = loop {
        thread::sleep(Duration::from_millis(250));
        if cancel.exists() {
            let _ = resolve::call(&[json!({"op":"render_cancel","job":id}), json!({"op":"render_forget","job":id})]);
            if let Some(p) = job["path"].as_str() {
                let _ = fs::remove_file(p);
            }
            return Ok(Outcome::Cancelled);
        }
        let state = resolve::one(json!({"op":"render_status","job":id}))
            .context("Resolve stopped answering during the render. The job may still be in Resolve's render queue")?;
        let fraction = state["percent"].as_f64().unwrap_or(0.) / 100.;
        if fraction - shown >= 0.01 {
            shown = fraction;
            progress(fraction.min(0.99), &format!("Rendering in Resolve · {:.0}%", fraction * 100.));
        }
        match state["status"].as_str().unwrap_or("") {
            "complete" => break state,
            "failed" => {
                let _ = resolve::one(json!({"op":"render_forget","job":id}));
                bail!("Resolve could not finish the render: {}", state["error"].as_str().filter(|e| !e.is_empty()).unwrap_or("no reason was reported"));
            }
            "cancelled" => {
                let _ = resolve::one(json!({"op":"render_forget","job":id}));
                return Ok(Outcome::Cancelled);
            }
            _ => {}
        }
    };
    let _ = resolve::one(json!({"op":"render_forget","job":id}));
    let path = end["path"].as_str().or(job["path"].as_str()).context("Resolve did not say where it wrote the file")?.to_owned();
    let bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    ensure!(bytes > 0, "Resolve reported the render complete but {path} is missing or empty");
    progress(1., "Render finished");
    let length = set.end.unwrap_or(view["duration"].as_f64().unwrap_or(0.)) - set.start.unwrap_or(0.);
    let measured = measured_kbps(Path::new(&path), length);
    let mut notes: Vec<Value> = job["notes"].as_array().cloned().unwrap_or_default();
    if let (Some(target), Some(got)) = (asked_kbps, measured) {
        if (got as f64) < target as f64 * 0.7 {
            notes.push(json!(format!("The file measures {:.1} Mb/s against a requested {:.1} Mb/s. Resolve treats the figure as a limit; raise it or use a mastering codec if detail looks soft.", got as f64 / 1000., target as f64 / 1000.)));
        }
    }
    let codec = end["videoCodec"].as_str().filter(|c| !c.is_empty()).or(job["codec"].as_str()).unwrap_or("");
    Ok(Outcome::Done(json!({"path":path,"bytes":bytes,"encoder":format!("{} · {codec}", caps["product"].as_str().unwrap_or("DaVinci Resolve")),
        "seconds":started.elapsed().as_secs_f64(),"container":job["container"],"codec":codec,"audioCodec":end["audioCodec"],
        "width":end["width"],"height":end["height"],"fps":end["fps"],"fallback":notes,"measuredKbps":measured,
        "source":"Camera originals unless proxy or optimized media is ticked in Deliver’s Advanced Settings"})))
}

/// Render the project with its own editor. `settings` holds the choices, or `retry` names an
/// earlier export whose saved settings are used again.
pub fn run(s: &mut Session, v: &Value) -> Result<Value> {
    // Scripts written before the export dialog send only a format and read `path` back.
    let quick = v["settings"].is_null() && v["retry"].is_null();
    let mut set: Settings = match v["retry"].as_str() {
        Some(id) => serde_json::from_value(
            s.d.exports.iter().find(|e| e["id"] == id).context("That export is no longer in this project")?["settings"].clone(),
        )?,
        None if quick => serde_json::from_value(json!({"dir":s.dir.join("outputs"),"codec":v["format"].as_str().unwrap_or("h264"),
            "name":format!("cut-{:03}-{}", s.d.head + 1, &uid()[..10])}))?,
        None => serde_json::from_value(v["settings"].clone()).context("Invalid export settings")?,
    };
    set.name = safe_name(&set.name);
    ensure!(set.dir.is_absolute(), "Choose a destination folder");
    fs::create_dir_all(&set.dir).with_context(|| format!("Cannot create {}", set.dir.display()))?;
    ensure!(matches!(set.codec.as_str(), "h264" | "hevc" | "prores" | "dnxhr" | "wav"), "Unknown export codec");
    ensure!(matches!(set.source.as_str(), "full" | "proxy"), "Unknown media source");
    let taken = |name: &str| fs::read_dir(&set.dir).map(|rows| rows.flatten().any(|e| e.path().file_stem().and_then(|n| n.to_str()) == Some(name))).unwrap_or(false);
    if taken(&set.name) {
        let base = set.name.clone();
        set.name = (2..10000).map(|n| format!("{base} {n}")).find(|n| !taken(n)).context("Choose another file name")?;
    }
    let cancel = cancel_file(&s.dir);
    let _ = fs::remove_file(&cancel);
    let id = uid()[..10].to_owned();
    let editor_name = if s.d.is_resolve() { "resolve" } else { "filmcraft" };
    s.d.exports.push(json!({"id":id,"at":now(),"editor":editor_name,"settings":set,"status":"rendering","retryOf":v["retry"]}));
    if s.d.exports.len() > 40 {
        let extra = s.d.exports.len() - 40;
        s.d.exports.drain(..extra);
    }
    if !s.d.is_resolve() {
        let extension = match set.codec.as_str() {
            "h264" | "hevc" => "mp4",
            "wav" => "wav",
            _ => "mov",
        };
        s.d.exports.last_mut().unwrap()["partial"] = json!(set.dir.join(format!("{}.{extension}", set.name)));
    }
    s.save()?;
    emit(if s.d.is_resolve() { "Queueing the render in DaVinci Resolve" } else { "Rendering in FilmCraft from the source media" });
    let outcome = if s.d.is_resolve() {
        deliver(s, &set, &cancel)
    } else {
        let extension = match set.codec.as_str() {
            "h264" | "hevc" => "mp4",
            "wav" => "wav",
            _ => "mov",
        };
        let out = set.dir.join(format!("{}.{extension}", set.name));
        filmcraft(s, &set, &out, &cancel)
    };
    let _ = fs::remove_file(&cancel);
    let record = s.d.exports.iter_mut().find(|e| e["id"] == id.as_str()).context("Export record lost")?;
    if let Some(map) = record.as_object_mut() {
        map.remove("partial");
    }
    match outcome {
        Ok(Outcome::Done(info)) => {
            record["status"] = json!("done");
            for (k, val) in info.as_object().unwrap() {
                record[k] = val.clone();
            }
        }
        Ok(Outcome::Cancelled) => {
            record["status"] = json!("cancelled");
            record["error"] = json!("Cancelled before the render finished. Nothing was kept.");
        }
        Ok(Outcome::Guided(steps)) => {
            record["status"] = json!("guided");
            record["steps"] = json!(steps);
        }
        Err(e) => {
            record["status"] = json!("failed");
            record["error"] = json!(format!("{e:#}"));
        }
    }
    let record = record.clone();
    s.save()?;
    if quick {
        ensure!(record["status"] == "done", "{}", record["error"].as_str().unwrap_or("The export did not finish"));
    }
    Ok(json!({"export":record,"path":record["path"],"exports":s.recent_exports()}))
}
