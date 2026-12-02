//! Picture edits whose source is chosen for what it visibly shows.
//!
//! The model may only *propose* a source. The engine works out what the brief means
//! (destination, required on-screen text, source in-point, duration) from the words of the brief
//! and the captured editor state, computes the exact source interval the edit will use, reads that
//! interval itself, and binds the edit only when what it read matches what the brief asks for.
//! A binding freezes the destination occurrence and revision, the incoming file and interval, and
//! the observation; preview, execution and acceptance all consume that binding, and each checks it
//! again before anything is applied. After the edit, the rendered timeline is read once more.
use crate::{
    agent::emit,
    editor::{self, Action},
    model::Model,
    project::{occurrence, Session},
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    hash::{Hash, Hasher},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
};

// ---------------------------------------------------------------------------------------------
// 1. What the brief means
// ---------------------------------------------------------------------------------------------

/// The parts of a brief that decide a picture edit, read from its words rather than from a model.
#[derive(Default, Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Terms {
    /// Text the incoming picture must visibly show, as written in the brief.
    pub words: Vec<String>,
    /// Where in the incoming source the picture starts, in seconds.
    pub source_in: Option<f64>,
    /// A length the brief states for a new shot, in seconds.
    pub duration: Option<f64>,
    /// The brief points at the current selection or playhead ("this", "selected", "here").
    pub deictic: bool,
    /// Timeline clips the brief names by id ("clip 17").
    pub clips: Vec<u64>,
    /// Timeline positions the brief names ("the cutaway at 9s", "at 00:00:09:00").
    pub times: Vec<f64>,
    /// What the brief says must survive ("timing", "effects", "sound", "ending").
    pub keep: Vec<String>,
}

const NUMBERS: &[&str] = &[
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
    "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
    "twenty",
];
const TEXT_CUES: &[&str] = &[
    "word", "words", "text", "title", "reads", "reading", "read", "says", "saying", "showing",
    "shows", "show", "sign", "caption", "label", "written", "lettering", "spelling",
];
const SHOT_NOUNS: &[&str] = &[
    "cutaway", "shot", "clip", "insert", "overlay", "occurrence", "picture", "one", "slot",
];
const UNITS: &[&str] = &["s", "sec", "secs", "second", "seconds"];

#[derive(Clone, Debug)]
struct Token {
    text: String,
    lower: String,
    quoted: bool,
}

fn tokens(brief: &str) -> Vec<Token> {
    let normalized = brief.replace(['“', '”'], "\"");
    let mut out = vec![];
    for (index, part) in normalized.split('"').enumerate() {
        let quoted = index % 2 == 1;
        if quoted {
            let phrase = part.trim();
            if !phrase.is_empty() {
                out.push(Token { text: phrase.to_owned(), lower: phrase.to_lowercase(), quoted });
            }
            continue;
        }
        // Keep decimal points and timecode colons inside numbers; hyphens separate words.
        let mut current = String::new();
        let chars: Vec<char> = part.chars().collect();
        for (i, ch) in chars.iter().enumerate() {
            let inside_number = (*ch == '.' || *ch == ':')
                && current.chars().last().is_some_and(|c| c.is_ascii_digit())
                && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit());
            if ch.is_alphanumeric() || inside_number || *ch == '#' {
                current.push(*ch);
            } else if !current.is_empty() {
                out.push(Token { lower: current.to_lowercase(), text: std::mem::take(&mut current), quoted });
            }
        }
        if !current.is_empty() {
            out.push(Token { lower: current.to_lowercase(), text: current, quoted });
        }
    }
    // "1.5s" and "2sec" carry their unit; split it off so numbers read the same either way.
    let mut split = vec![];
    for t in out {
        let digits: String = t.text.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let rest = &t.text[digits.len()..];
        if !t.quoted && !digits.is_empty() && !rest.is_empty() && UNITS.contains(&rest.to_lowercase().as_str()) {
            split.push(Token { text: digits.clone(), lower: digits, quoted: false });
            split.push(Token { text: rest.to_owned(), lower: rest.to_lowercase(), quoted: false });
        } else {
            split.push(t);
        }
    }
    split
}

fn number(t: &Token) -> Option<f64> {
    if t.quoted {
        return None;
    }
    if let Some(i) = NUMBERS.iter().position(|n| *n == t.lower) {
        return Some(i as f64);
    }
    t.lower.trim_start_matches('#').parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.)
}

/// "00:00:12:00" (with frames, read at 24 fps only for its whole seconds), "0:12" or "12".
fn clock(t: &Token) -> Option<f64> {
    let parts: Vec<f64> = t.lower.split(':').map(|p| p.parse::<f64>().ok()).collect::<Option<_>>()?;
    match parts.len() {
        2 => Some(parts[0] * 60. + parts[1]),
        3 => Some(parts[0] * 3600. + parts[1] * 60. + parts[2]),
        4 => Some(parts[0] * 3600. + parts[1] * 60. + parts[2] + parts[3] / 24.),
        _ => None,
    }
}

fn is_unit(t: Option<&Token>) -> bool {
    t.is_some_and(|t| UNITS.contains(&t.lower.as_str()))
}

pub fn terms(brief: &str) -> Terms {
    let t = tokens(brief);
    let mut out = Terms::default();
    let near = |i: usize, back: usize, set: &[&str]| t[i.saturating_sub(back)..i].iter().any(|x| set.contains(&x.lower.as_str()));
    let mut skip = 0;
    for (i, tok) in t.iter().enumerate() {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        // Visible text: a quoted phrase or an all-capitals word right after a text cue.
        let shouting = !tok.quoted
            && tok.text.chars().count() >= 2
            && tok.text.chars().all(|c| c.is_uppercase() || c.is_ascii_digit())
            && tok.text.chars().any(char::is_alphabetic);
        if (tok.quoted || shouting) && near(i, 4, TEXT_CUES) {
            let word = tok.text.trim().to_owned();
            if !out.words.iter().any(|w: &String| w.eq_ignore_ascii_case(&word)) {
                out.words.push(word);
            }
            continue;
        }
        let half = tok.lower == "half" && t.get(i.wrapping_sub(1)).is_some_and(|p| p.lower == "a" || p.lower == "and");
        let value = if half { Some(0.5) } else { number(tok) };
        if let Some(n) = value {
            // "one and a half seconds"
            let (n, unit_at) = if t.get(i + 1).is_some_and(|x| x.lower == "and")
                && t.get(i + 2).is_some_and(|x| x.lower == "a")
                && t.get(i + 3).is_some_and(|x| x.lower == "half")
            {
                skip = 3;
                (n + 0.5, i + 4)
            } else if half {
                (n, i + 1)
            } else {
                (n, i + 1)
            };
            if is_unit(t.get(unit_at)) {
                let after: Vec<&str> = t[unit_at + 1..(unit_at + 4).min(t.len())].iter().map(|x| x.lower.as_str()).collect();
                let before = &t[i.saturating_sub(3)..i];
                let source_word = before.iter().any(|x| x.lower == "source" || x.lower == "in" && before.iter().any(|y| y.lower == "source"));
                if after.first() == Some(&"into") || after.first() == Some(&"in") && after.get(1).is_some_and(|w| matches!(*w, "to" | "of")) || source_word {
                    out.source_in = Some(n);
                } else if before.iter().any(|x| x.lower == "at") && !before.iter().any(|x| x.lower == "source") {
                    out.times.push(n);
                } else if after.iter().any(|w| SHOT_NOUNS.contains(w) || *w == "long" || *w == "only")
                    || before.iter().any(|x| matches!(x.lower.as_str(), "for" | "lasting"))
                {
                    out.duration = Some(n);
                }
                continue;
            }
            if i > 0 && matches!(t[i - 1].lower.as_str(), "clip" | "occurrence" | "id") && tok.lower.chars().all(|c| c.is_ascii_digit() || c == '#') {
                out.clips.push(n as u64);
                continue;
            }
        }
        if let Some(seconds) = clock(tok).filter(|_| tok.lower.contains(':')) {
            if i > 0 && t[i - 1].lower == "at" {
                out.times.push(seconds);
            }
        }
        match tok.lower.as_str() {
            "selected" | "selection" | "here" | "playhead" => out.deictic = true,
            "this" if t[i + 1..(i + 3).min(t.len())].iter().any(|x| SHOT_NOUNS.contains(&x.lower.as_str())) => out.deictic = true,
            "timing" | "effects" | "effect" | "grade" | "sound" | "audio" | "ending" | "length" | "duration" => {
                if t[i.saturating_sub(8)..i].iter().any(|x| matches!(x.lower.as_str(), "keep" | "preserve" | "retain" | "maintain")) {
                    out.keep.push(tok.lower.clone());
                }
            }
            _ => {}
        }
    }
    out
}

/// Words of `text`, upper-cased, letters and digits only.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_uppercase).collect()
}
/// Whether every word of `wanted` appears, in order and next to each other, in what was read.
pub fn shows(observed: &str, wanted: &str) -> bool {
    let (seen, want) = (words(observed), words(wanted));
    !want.is_empty() && seen.windows(want.len()).any(|w| w == want.as_slice())
}

// ---------------------------------------------------------------------------------------------
// 2. The request: destination and interval, from the brief and the editor state
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub op: String,
    /// The timeline occurrence whose picture changes (replace_picture).
    pub clip: Option<u64>,
    /// Where a new cutaway starts on the timeline.
    pub at: Option<f64>,
    pub words: Vec<String>,
    pub source_in: f64,
    pub duration: f64,
    /// Where each decision came from, and what the model said that was overruled.
    pub notes: Vec<String>,
}

pub enum Resolved {
    Ready(Request),
    /// A decision the brief and the editor state cannot make.
    Ask(String),
}

fn video_at(view: &Value, at: f64) -> Option<&Value> {
    // The occurrence the viewer sees: the highest video track with picture at that time.
    view["clips"]
        .as_array()?
        .iter()
        .filter(|c| crate::finishing::video(c))
        .filter(|c| c["start"].as_f64().unwrap_or(0.) <= at + 1e-6 && at < c["end"].as_f64().unwrap_or(0.) - 1e-6)
        .max_by_key(|c| c["track"].as_str().and_then(|t| t[1..].parse::<u32>().ok()).unwrap_or(0))
}

/// Decide what a picture milestone means. `shot` is what the model proposed for it; only its
/// source suggestion is used freely. A destination comes from the selection or an explicit
/// reference in the brief, never from what the incoming source is called or shows.
pub fn request(op: &str, brief: &Terms, focus: &Value, view: &Value, shot: &Value) -> Resolved {
    let mut notes = vec![];
    let proposed = |k: &str| shot.get(k).and_then(Value::as_f64);
    let selected = focus.pointer("/selected/current/clip").and_then(Value::as_u64);
    let selection_gone = focus.get("selected").is_some_and(|s| !s.is_null()) && selected.is_none();
    let source_in = match (brief.source_in, proposed("source")) {
        (Some(b), Some(m)) if (b - m).abs() > 1e-6 => {
            notes.push(format!("The model proposed source {m:.3} s; the brief says {b:.3} s."));
            b
        }
        (Some(b), _) => b,
        (None, Some(m)) => {
            notes.push(format!("The brief gives no source in-point; using the proposed {m:.3} s, checked against the source itself."));
            m
        }
        (None, None) => 0.,
    };
    if op == "replace_picture" {
        let mut named: Vec<u64> = brief
            .clips
            .iter()
            .copied()
            .filter(|id| view["clips"].as_array().into_iter().flatten().any(|c| c["id"] == *id && crate::finishing::video(c)))
            .collect();
        for t in &brief.times {
            if let Some(id) = video_at(view, *t).and_then(|c| c["id"].as_u64()) {
                named.push(id);
            }
        }
        named.sort();
        named.dedup();
        let clip = match (named.as_slice(), selected) {
            ([one], Some(sel)) if *one != sel && brief.deictic => {
                return Resolved::Ask(format!("The brief names clip {one} but also refers to the selected shot, clip {sel}. Which one should change?"))
            }
            ([one], _) => {
                notes.push(format!("Destination clip {one} is named in the brief."));
                *one
            }
            ([], Some(sel)) => {
                notes.push(format!("Destination is the selected occurrence, clip {sel}."));
                sel
            }
            ([], None) if selection_gone => return Resolved::Ask("The selected shot is no longer in this revision. Select the shot to change and try again.".into()),
            ([], None) => return Resolved::Ask("Select the shot whose picture should change, or name it by its time on the timeline, then try again.".into()),
            (many, _) => return Resolved::Ask(format!("The brief points at more than one shot (clips {}). Name just one.", many.iter().map(u64::to_string).collect::<Vec<_>>().join(", "))),
        };
        if let Some(m) = shot.get("clip").and_then(Value::as_u64).filter(|m| *m != clip) {
            notes.push(format!("The model proposed clip {m} as the destination; that was overruled."));
        }
        let Some(target) = view["clips"].as_array().into_iter().flatten().find(|c| c["id"] == clip) else {
            return Resolved::Ask(format!("Clip {clip} is not in this revision."));
        };
        if !crate::finishing::video(target) {
            return Resolved::Ask(format!("Clip {clip} has no picture to replace."));
        }
        let span = target["sourceOut"].as_f64().unwrap_or(0.) - target["sourceIn"].as_f64().unwrap_or(0.);
        if let Some(d) = brief.duration.filter(|d| (d - span).abs() > 1e-3) {
            notes.push(format!("The brief mentions {d:.3} s, but replacing a picture keeps the occurrence's own {span:.3} s."));
        }
        return Resolved::Ready(Request { op: op.into(), clip: Some(clip), at: None, words: brief.words.clone(), source_in, duration: span, notes });
    }
    // A new cutaway: placed at a time, not over an occurrence.
    let at = if let Some(t) = brief.times.first() {
        notes.push(format!("Cutaway position {t:.3} s is named in the brief."));
        Some(*t)
    } else if !focus.is_null() {
        let mapped = focus.pointer("/selected/currentTimeOfOriginalFrame").and_then(Value::as_f64)
            .or_else(|| focus["atPlayhead"].as_array().into_iter().flatten().find_map(|f| f["currentTimeOfOriginalFrame"].as_f64()))
            .or_else(|| focus["originalPlayhead"].as_f64());
        if let Some(t) = mapped {
            notes.push(format!("Cutaway position {t:.3} s is the captured playhead."));
        }
        mapped
    } else {
        proposed("at")
    };
    let Some(at) = at else {
        return Resolved::Ask("Park the playhead where the cutaway should start, or give its time, then try again.".into());
    };
    if let Some(m) = proposed("at").filter(|m| (m - at).abs() > 1e-3) {
        notes.push(format!("The model proposed timeline {m:.3} s; that was overruled."));
    }
    let duration = match (brief.duration, proposed("duration")) {
        (Some(d), _) => d,
        (None, Some(m)) if m > 0. => m,
        _ => return Resolved::Ask("How long should the cutaway be?".into()),
    };
    Resolved::Ready(Request { op: op.into(), clip: None, at: Some(at), words: brief.words.clone(), source_in, duration, notes })
}

impl Request {
    pub fn action(&self, item: u64) -> Action {
        match self.clip {
            Some(clip) => Action::ReplacePicture { clip, item, source: self.source_in },
            None => Action::Cutaway { item, at: self.at.unwrap_or(0.), source: self.source_in, duration: self.duration },
        }
    }
    pub fn interval(&self) -> (f64, f64) {
        (self.source_in, self.source_in + self.duration)
    }
}

// ---------------------------------------------------------------------------------------------
// 3. Reading what is on screen
// ---------------------------------------------------------------------------------------------

/// How on-screen text is read. Neither reader is told what the brief expects.
pub enum Reader<'a> {
    /// An OCR program with Tesseract's command line: `<program> <image> stdout`.
    Ocr(PathBuf),
    /// A vision model asked only to transcribe the visible text of one image.
    Vision(&'a Model),
}
impl Reader<'_> {
    pub fn find(model: Option<&Model>) -> Option<Reader<'_>> {
        if let Some(p) = std::env::var_os("RILLFRAME_OCR").map(PathBuf::from).filter(|p| p.is_file()) {
            return Some(Reader::Ocr(p));
        }
        if let Some(p) = editor::locate("tesseract") {
            return Some(Reader::Ocr(p));
        }
        model.filter(|m| m.vision).map(Reader::Vision)
    }
    pub fn name(&self) -> &'static str {
        match self {
            Reader::Ocr(_) => "ocr",
            Reader::Vision(_) => "vision model, blinded transcription",
        }
    }
    pub fn read(&self, png: &[u8]) -> Result<String> {
        match self {
            Reader::Ocr(exe) => {
                let dir = tempfile::tempdir()?;
                let image = dir.path().join("frame.png");
                fs::write(&image, png)?;
                let out = editor::hidden(exe)
                    .arg(&image)
                    .args(["stdout", "--psm", "11"])
                    .stdin(Stdio::null())
                    .output()
                    .context("Could not start the OCR program")?;
                ensure!(out.status.success(), "OCR failed: {}", String::from_utf8_lossy(&out.stderr).trim());
                Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
            }
            Reader::Vision(model) => model.read_text(png),
        }
    }
}

/// Frames of media items and of the timeline, rendered by FilmCraft, which owns the timeline.
pub struct Looker<'a> {
    project: PathBuf,
    scratch: tempfile::TempDir,
    sequences: HashMap<u64, (PathBuf, f64, f64)>,
    pub reader: Reader<'a>,
}
#[derive(Debug)]
pub enum Sight {
    Text(String),
    Offline(String),
}
impl<'a> Looker<'a> {
    pub fn new(project: &Path, reader: Reader<'a>) -> Result<Self> {
        Ok(Self { project: project.to_owned(), scratch: tempfile::tempdir()?, sequences: HashMap::new(), reader })
    }
    fn sequence(&mut self, item: u64) -> Result<(PathBuf, f64, f64)> {
        if let Some(s) = self.sequences.get(&item) {
            return Ok(s.clone());
        }
        let path = self.scratch.path().join(format!("source-{item}.fcproj"));
        editor::batch(Some(&self.project), &path, &[editor::command("file.newSequenceFromClip", json!({"items":[item]}))])?;
        let seq: Value = serde_json::from_str(&editor::cli(Some(&path), None, &["inspect", "sequence"], None)?)?;
        let rate = &seq["settings"]["frame_rate"];
        let frame = rate["den"].as_f64().unwrap_or(1.) / rate["num"].as_f64().unwrap_or(24.).max(1.);
        let width = seq["settings"]["width"].as_f64().unwrap_or(1920.).max(16.);
        let entry = (path, frame, width);
        self.sequences.insert(item, entry.clone());
        Ok(entry)
    }
    fn render(&self, project: &Path, seconds: f64, width: f64) -> Result<Vec<u8>> {
        // Large enough for small lettering, small enough to keep memory low.
        let target = match self.reader {
            Reader::Ocr(_) => 960.,
            Reader::Vision(_) => 640.,
        };
        let png = self.scratch.path().join("frame.png");
        let _ = fs::remove_file(&png);
        // No --allow-offline: a placeholder frame must never count as evidence.
        editor::cli(
            Some(project),
            None,
            &["render", "--seconds", &format!("{seconds:.6}"), "--scale", &format!("{:.4}", (target / width).min(1.)), "--out", png.to_str().context("Invalid frame path")?],
            None,
        )?;
        Ok(fs::read(&png)?)
    }
    /// Sample times inside [a, b): its first frame, its middle and its last frame.
    pub fn times(a: f64, b: f64, frame: f64) -> Vec<f64> {
        let last = (b - frame).max(a);
        let mut t = vec![a, (a + b) / 2., last];
        t.dedup_by(|x, y| (*x - *y).abs() < frame / 2.);
        t
    }
    pub fn source(&mut self, item: u64, seconds: f64, file: Option<&Path>) -> Result<(Sight, Vec<u8>)> {
        if let Some(f) = file.filter(|f| !f.is_file()) {
            return Ok((Sight::Offline(format!("{} is missing", f.display())), vec![]));
        }
        let (seq, _, width) = self.sequence(item)?;
        match self.render(&seq, seconds, width) {
            Ok(png) => Ok((Sight::Text(self.reader.read(&png)?), png)),
            Err(e) if format!("{e:#}").to_lowercase().contains("offline") => Ok((Sight::Offline(format!("{e:#}")), vec![])),
            Err(e) => Err(e),
        }
    }
    pub fn frame_of(&mut self, item: u64) -> Result<f64> {
        Ok(self.sequence(item)?.1)
    }
    pub fn timeline(&self, project: &Path, seconds: f64) -> Result<(String, Vec<u8>)> {
        let seq: Value = serde_json::from_str(&editor::cli(Some(project), None, &["inspect", "sequence"], None)?)?;
        let width = seq["settings"]["width"].as_f64().unwrap_or(1920.).max(16.);
        let png = self.render(project, seconds, width)?;
        Ok((self.reader.read(&png)?, png))
    }
}

// ---------------------------------------------------------------------------------------------
// 4. Verifying a proposed source, and searching when it is wrong
// ---------------------------------------------------------------------------------------------

fn media_file(project: &Path, item: u64) -> Option<PathBuf> {
    let doc: Value = serde_json::from_reader(fs::File::open(project).ok()?).ok()?;
    let rel = doc["project"]["items"][item.to_string()]["kind"]["Media"].pointer("/media/File/path")?.as_str()?;
    let path = project.parent()?.join(rel);
    Some(path.canonicalize().unwrap_or(path))
}
/// Size, time and a hash of the start and end of the file: enough to notice a replaced file.
pub fn fingerprint(path: &Path) -> Result<Value> {
    let meta = fs::metadata(path).with_context(|| format!("{} is offline", path.display()))?;
    let mut f = fs::File::open(path)?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    let n = f.read(&mut buf)?;
    buf[..n].hash(&mut h);
    if meta.len() > buf.len() as u64 {
        f.seek(SeekFrom::End(-(buf.len() as i64).min(meta.len() as i64)))?;
        let n = f.read(&mut buf)?;
        buf[..n].hash(&mut h);
    }
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs());
    Ok(json!({"path":path,"bytes":meta.len(),"modified":modified,"hash":format!("{:016x}",h.finish())}))
}

pub enum Outcome {
    Bound { action: Action, binding: Value },
    Ask { question: String, frames: Vec<Value> },
}

/// How many sources may be read for one request before Rillframe asks instead.
pub const BUDGET: usize = 24;

/// Check the proposed source, and others when it fails, by reading the exact interval the edit
/// would use. `nominee` is what the model proposed; `named` restricts the search to sources the
/// brief names; `tried` holds earlier rejections (kept in the project), which are not read again.
#[allow(clippy::too_many_arguments)]
pub fn choose(
    s: &Session,
    view: &Value,
    looker: Option<&mut Looker>,
    req: &Request,
    nominee: Option<u64>,
    hints: &[u64],
    brief: &str,
    tried: &mut Vec<Value>,
) -> Result<Outcome> {
    let project = s.current();
    let (a, b) = req.interval();
    let lower = brief.to_lowercase();
    let media: Vec<&Value> = view["media"].as_array().into_iter().flatten().filter(|m| m["type"] != "Audio" && m["type"] != "Sequence").collect();
    let named: Vec<u64> = media
        .iter()
        .filter(|m| m["name"].as_str().is_some_and(|n| n.len() > 2 && lower.contains(&n.to_lowercase())))
        .filter_map(|m| m["id"].as_u64())
        .collect();
    // A source named as the destination's own media would decide nothing about the incoming one.
    let destination_item = req.clip.and_then(|c| view["clips"].as_array().into_iter().flatten().find(|r| r["id"] == c)).and_then(|c| c["item"].as_u64());
    let named: Vec<u64> = named.into_iter().filter(|id| Some(*id) != destination_item || req.words.is_empty()).collect();
    let mut order: Vec<u64> = vec![];
    for id in nominee.into_iter().chain(hints.iter().copied()).chain(media.iter().filter_map(|m| m["id"].as_u64())) {
        if !order.contains(&id) && (named.is_empty() || named.contains(&id)) {
            order.push(id);
        }
    }
    let row = |id: u64| media.iter().find(|m| m["id"] == id).copied();
    if let Some(n) = nominee.filter(|n| row(*n).is_none()) {
        tried.push(json!({"item":n,"interval":[a,b],"result":"not a picture source in this project","proposedBy":"model"}));
    }
    let eligible: Vec<u64> = order.into_iter().filter(|id| row(*id).is_some_and(|m| m["duration"].as_f64().unwrap_or(0.) + 1e-6 >= b || m["type"] == "Graphic")).collect();
    let short: Vec<String> = media.iter().filter(|m| m["duration"].as_f64().unwrap_or(0.) + 1e-6 < b).filter_map(|m| m["name"].as_str().map(str::to_owned)).collect();
    if req.words.is_empty() {
        // Nothing literal to read: the proposed source is used as proposed, within its length.
        let item = nominee.filter(|n| eligible.contains(n)).context("Choose a source long enough for the requested interval")?;
        let action = req.action(item);
        editor::commands(&action, view)?;
        let file = media_file(&project, item);
        return Ok(Outcome::Bound { binding: binding(s, view, req, item, file.as_deref(), json!({"reader":"none","note":"The brief names no on-screen text, so the picture was not read."}), tried)?, action });
    }
    let want = req.words.join(" ");
    let Some(looker) = looker else {
        return Ok(Outcome::Ask {
            question: format!("The brief asks for a source showing “{want}”, but nothing here can read on-screen text: install Tesseract OCR, or connect a model that can see images. No source was chosen."),
            frames: vec![],
        });
    };
    let mut matches: Vec<Match> = vec![];
    let (mut offline, mut read, mut decided) = (vec![], 0usize, 0usize);
    let mut seen: Vec<String> = vec![];
    for id in &eligible {
        let m = row(*id).unwrap();
        let name = m["name"].as_str().unwrap_or("").to_owned();
        let file = media_file(&project, *id);
        let print = file.as_deref().and_then(|f| fingerprint(f).ok());
        // A source already rejected for this interval is not read again unless its file changed.
        if let Some(old) = tried.iter().find(|t| t["item"] == *id && t["interval"] == json!([a, b]) && t["file"] == json!(print) && t["result"] != "match") {
            seen.push(format!("{name} {} (checked earlier)", old["result"].as_str().unwrap_or("was rejected")));
            decided += 1;
            continue;
        }
        if read >= BUDGET {
            break;
        }
        read += 1;
        decided += 1;
        emit(&format!("Checking {name} from {a:.2} s to {b:.2} s for “{want}”"));
        let frame = looker.frame_of(*id).unwrap_or(1. / 24.);
        let mut frames: Vec<(f64, String, Vec<u8>)> = vec![];
        let mut verdict = "match".to_owned();
        // The middle first: most sources fail there, and one read is enough to reject them.
        let mut times = Looker::times(a, b, frame);
        if times.len() == 3 {
            times.swap(0, 1);
        }
        for t in times {
            let (sight, png) = looker.source(*id, t, file.as_deref())?;
            match sight {
                Sight::Offline(why) => {
                    verdict = format!("is offline ({why})");
                    break;
                }
                Sight::Text(text) => {
                    let ok = shows(&text, &want);
                    frames.push((t, text.clone(), png));
                    if !ok {
                        verdict = if text.trim().is_empty() { format!("shows no readable text at {t:.2} s") } else { format!("shows “{}” at {t:.2} s", text.trim()) };
                        break;
                    }
                }
            }
        }
        let attempt = json!({"item":id,"name":name,"interval":[a,b],"file":print,"result":verdict,"proposedBy":if Some(*id)==nominee {"model"} else {"engine"},
            "reader":looker.reader.name(),"frames":frames.iter().map(|f| json!({"t":f.0,"text":f.1})).collect::<Vec<_>>()});
        tried.push(attempt);
        if verdict.starts_with("is offline") {
            // Not ruled out: it may show the text too, so it does not count as checked.
            offline.push(name.clone());
            decided -= 1;
        }
        if verdict == "match" {
            matches.push((*id, name, frames, file));
        } else {
            seen.push(format!("{name} {verdict}"));
            if Some(*id) == nominee {
                emit(&format!("Rejected the proposed source {name}: it {verdict}, not “{want}”"));
            }
        }
    }
    let unchecked = eligible.len().saturating_sub(decided);
    let span = format!("from {a:.2} s to {b:.2} s");
    match matches.len() {
        1 if unchecked == 0 && offline.is_empty() => {
            let (item, name, frames, file) = matches.pop().unwrap();
            let action = req.action(item);
            editor::commands(&action, view)?;
            emit(&format!("{name} shows “{want}” {span}"));
            let observation = json!({"reader":looker.reader.name(),"expected":want,
                "frames":frames.iter().map(|f| json!({"t":f.0,"text":f.1})).collect::<Vec<_>>()});
            Ok(Outcome::Bound { binding: binding(s, view, req, item, file.as_deref(), observation, tried)?, action })
        }
        0 => {
            let mut q = format!("No source shows “{want}” {span}.");
            if !seen.is_empty() {
                q.push_str(&format!(" Checked: {}.", seen.join("; ")));
            }
            if !offline.is_empty() {
                q.push_str(&format!(" {} could not be checked because the file is offline; relink it and resume.", offline.join(", ")));
            }
            if !short.is_empty() {
                q.push_str(&format!(" Too short for this interval: {}.", short.join(", ")));
            }
            if unchecked > 0 {
                q.push_str(&format!(" {unchecked} more sources were not read: Rillframe reads at most {BUDGET} sources per request; name the source in your direction to check it directly."));
            }
            q.push_str(" Give a different in-point or name the source to use.");
            Ok(Outcome::Ask { question: q, frames: vec![] })
        }
        _ => {
            let shown = save_frames(s, &matches)?;
            let list = matches.iter().map(|m| m.1.clone()).collect::<Vec<_>>();
            let q = if matches.len() == 1 && !offline.is_empty() {
                format!("{} shows “{want}” {span}, but {} could not be checked because the file is offline, and it may show it too. Relink it, or name the source to use, for example “use {}”.", list[0], offline.join(", "), list[0])
            } else if matches.len() == 1 {
                format!("{} shows “{want}” {span}, but {unchecked} other sources were not read (the limit is {BUDGET} per request). Name the source to use, for example “use {}”.", list[0], list[0])
            } else {
                format!("{} {} show “{want}” {span}, and the brief does not say which one. Name the source to use, for example “use {}”.", list.join(" and "), if list.len() == 2 { "both" } else { "all" }, list[0])
            };
            Ok(Outcome::Ask { question: q, frames: shown })
        }
    }
}

type Match = (u64, String, Vec<(f64, String, Vec<u8>)>, Option<PathBuf>);
fn save_frames(s: &Session, matches: &[Match]) -> Result<Vec<Value>> {
    let dir = s.dir.join("questions");
    fs::create_dir_all(&dir)?;
    let mut out = vec![];
    for (item, name, frames, _) in matches {
        let Some((t, text, png)) = frames.iter().find(|f| !f.2.is_empty()) else { continue };
        let path = dir.join(format!("{}-{item}.png", crate::project::uid()));
        fs::write(&path, png)?;
        out.push(json!({"item":item,"name":name,"seconds":t,"text":text,"path":path}));
    }
    Ok(out)
}

fn binding(s: &Session, view: &Value, req: &Request, item: u64, file: Option<&Path>, observation: Value, tried: &[Value]) -> Result<Value> {
    let action = req.action(item);
    let destination = match req.clip {
        Some(clip) => {
            let c = crate::finishing::clip(view, clip)?;
            let mut snap = occurrence(c);
            snap["effects"] = c["effects"].clone();
            json!({"clip":clip,"occurrence":snap})
        }
        None => json!({"at":req.at,"duration":req.duration}),
    };
    let media = view["media"].as_array().into_iter().flatten().find(|m| m["id"] == item).cloned().unwrap_or_default();
    let file = file.map(fingerprint).transpose()?;
    Ok(json!({"op":req.op,"action":action,"request":req,"revision":s.d.head,"revisionFile":s.d.history[s.d.head].file,"destination":destination,
        "media":{"item":item,"name":media["name"],"file":file},"interval":[req.source_in, req.source_in + req.duration],
        "observation":observation,"rejected":tried.iter().filter(|t| t["result"] != "match").cloned().collect::<Vec<_>>()}))
}

// ---------------------------------------------------------------------------------------------
// 5. Revalidating a frozen binding, and reading the edited timeline
// ---------------------------------------------------------------------------------------------

fn ancestors(s: &Session) -> Vec<usize> {
    let mut out = vec![];
    let mut at = Some(s.d.head);
    while let Some(i) = at {
        if out.contains(&i) {
            break;
        }
        out.push(i);
        at = s.d.history.get(i).and_then(|r| r.parent);
    }
    out
}

/// Stop before applying a binding whose evidence no longer holds.
pub fn revalidate(s: &Session, view: &Value, binding: &Value) -> Result<()> {
    let revision = binding["revision"].as_u64().context("The saved shot choice has no revision")? as usize;
    let same_file = s.d.history.get(revision).is_some_and(|r| binding["revisionFile"] == r.file.as_str());
    ensure!(
        same_file && ancestors(s).contains(&revision),
        "The project was restored to a revision the saved shot choice was not made for. Build the plan again."
    );
    if let Some(clip) = binding["destination"]["clip"].as_u64() {
        let now = view["clips"].as_array().into_iter().flatten().find(|c| c["id"] == clip);
        let Some(now) = now else {
            bail!("The destination occurrence, clip {clip}, is no longer in the timeline. Nothing was changed.");
        };
        let then = &binding["destination"]["occurrence"];
        for key in ["item", "track", "start", "end", "sourceIn", "sourceOut"] {
            ensure!(
                now[key] == then[key],
                "The destination occurrence, clip {clip}, changed since its source was checked ({key} was {}, now {}). Nothing was changed; resume to check it again.",
                then[key],
                now[key]
            );
        }
    }
    let item = binding["media"]["item"].as_u64().context("The saved shot choice has no source")?;
    let row = view["media"].as_array().into_iter().flatten().find(|m| m["id"] == item);
    ensure!(
        row.is_some_and(|m| m["name"] == binding["media"]["name"]),
        "The checked source {} is no longer in the media bin. Nothing was changed.",
        binding["media"]["name"]
    );
    if let Some(saved) = binding["media"]["file"].as_object() {
        let path = PathBuf::from(saved["path"].as_str().unwrap_or(""));
        let now = fingerprint(&path).map_err(|_| anyhow::anyhow!("The checked source {} is offline. Relink it; nothing was changed.", path.display()))?;
        ensure!(
            now["bytes"] == saved["bytes"] && now["hash"] == saved["hash"],
            "The source file {} changed after it was checked. Nothing was changed; resume to check it again.",
            path.display()
        );
    }
    Ok(())
}

/// Read the edited timeline where the new picture is, as the viewer will see it.
pub fn check_picture(looker: &Looker, edited: &Path, after: &Value, binding: &Value) -> Result<Value> {
    let words: Vec<String> = serde_json::from_value(binding["request"]["words"].clone()).unwrap_or_default();
    let item = binding["media"]["item"].as_u64().context("Missing bound source")?;
    let shot = match binding["destination"]["clip"].as_u64() {
        Some(clip) => crate::finishing::clip(after, clip)?.clone(),
        None => {
            let at = binding["destination"]["at"].as_f64().unwrap_or(0.);
            after["clips"].as_array().into_iter().flatten()
                .find(|c| c["item"] == item && crate::finishing::video(c) && (c["start"].as_f64().unwrap_or(-1.) - at).abs() < 1e-3)
                .cloned()
                .context("The new cutaway is not in the edited timeline")?
        }
    };
    if words.is_empty() {
        return Ok(json!({"checked":false}));
    }
    let want = words.join(" ");
    let rate = &after["settings"]["frame_rate"];
    let frame = rate["den"].as_f64().unwrap_or(1.) / rate["num"].as_f64().unwrap_or(24.).max(1.);
    let (a, b) = (shot["start"].as_f64().unwrap_or(0.), shot["end"].as_f64().unwrap_or(0.));
    let mut frames = vec![];
    for t in Looker::times(a, b, frame) {
        let (text, _) = looker.timeline(edited, t)?;
        ensure!(
            shows(&text, &want),
            "The edited timeline at {t:.2} s shows {} instead of “{want}”, so the new picture is hidden, on the wrong layer or not what was checked. The previous revision is still active.",
            if text.trim().is_empty() { "no readable text".to_owned() } else { format!("“{}”", text.trim()) }
        );
        frames.push(json!({"t":t,"text":text}));
    }
    Ok(json!({"checked":true,"reader":looker.reader.name(),"frames":frames}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_the_failing_brief() {
        let t = terms("Swap the picture in this selected cutaway for the source showing the word WINDOW, starting one second into that source. Keep the timing, effects, sound, and ending.");
        assert_eq!(t.words, ["WINDOW"]);
        assert_eq!(t.source_in, Some(1.));
        assert!(t.deictic);
        assert!(t.clips.is_empty() && t.times.is_empty());
        assert_eq!(t.keep, ["timing", "effects", "sound", "ending"]);
        let t = terms("Place a one-second picture-only cutaway showing the word LETTER here at the playhead. Preserve the underlying sound and sequence length.");
        assert_eq!((t.words.as_slice(), t.duration, t.deictic), (&["LETTER".to_owned()][..], Some(1.), true));
    }
    #[test]
    fn names_a_different_shot_explicitly() {
        let t = terms("Replace the picture of clip 17 with the title that reads \"OPEN DAILY\" from 2.5s into the source");
        assert_eq!((t.clips.as_slice(), t.words.as_slice(), t.source_in), (&[17][..], &["OPEN DAILY".to_owned()][..], Some(2.5)));
        let t = terms("Swap the cutaway at 00:00:09:00 for the one showing GARDEN");
        assert_eq!((t.times.as_slice(), t.words.as_slice(), t.deictic), (&[9.][..], &["GARDEN".to_owned()][..], false));
        let t = terms("Use C002.mp4 for the shot at 12 seconds, one and a half seconds into the source");
        assert_eq!((t.times.as_slice(), t.source_in), (&[12.][..], Some(1.5)));
        assert!(t.words.is_empty(), "a file name is not on-screen text");
    }
    #[test]
    fn compares_readings_in_code() {
        assert!(shows("WINDOW\n", "WINDOW"));
        assert!(shows("the window!", "WINDOW"));
        assert!(shows("Open daily 9-5", "OPEN DAILY"));
        assert!(!shows("WIDOW", "WINDOW"));
        assert!(!shows("WINDOWS", "WINDOW"));
        assert!(!shows("", "WINDOW"));
    }
}
