//! Direct access to FilmCraft's own command catalog, so the agent is not limited to the
//! built-in actions: any editing command the editor exposes can be searched, queried and run.
use crate::editor::{self, command, TICKS};
use anyhow::{bail, ensure, Context, Result};
use base64::Engine as _;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{fs, path::Path, sync::OnceLock};

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    #[serde(default)]
    pub params: Map<String, Value>,
}

pub fn catalog() -> Result<&'static Vec<Value>> {
    static CACHE: OnceLock<Vec<Value>> = OnceLock::new();
    if let Some(c) = CACHE.get() {
        return Ok(c);
    }
    let list: Vec<Value> =
        serde_json::from_str(&editor::cli(None, None, &["commands", "--json"], None)?)
            .context("Invalid FilmCraft command catalog")?;
    let _ = CACHE.set(list);
    Ok(CACHE.get().unwrap())
}

/// Namespaces that edit or read the project. Everything else (files, export, preferences,
/// shortcuts, jobs, the media browser) stays out of the agent's reach.
const OPEN: &[&str] = &[
    "clip",
    "sequence",
    "trim",
    "timeline",
    "markers",
    "effects",
    "captions",
    "lumetri",
    "graphics",
    "masks",
    "mixer",
    "clipMixer",
    "essentialSound",
    "multicam",
    "transcript",
    "labels",
    "playhead",
    "source",
    "metadata",
    "colors",
    "color",
    "edit",
    "tts",
];
const LISTED: &[&str] = &[
    "file.newSequence",
    "file.newSequenceFromClip",
    "file.newBin",
    "file.newBinFromSelection",
    "file.newAdjustmentLayer",
    "file.newBarsAndTone",
    "file.newBlackVideo",
    "file.newColorMatte",
    "file.newCountingLeader",
    "file.newTransparentVideo",
    "project.select",
    "project.delete",
    "project.moveToBin",
    "project.setMarks",
    "project.inspect",
    "project.items",
    "project.notes",
    "project.setNotes",
    "project.renameBin",
    "project.selectAll",
    "project.deselectAll",
    "presets.list",
    "presets.apply",
    "lut.list",
    "state.inspect",
];
const BLOCKED_WORDS: &[&str] = &[
    "export",
    "import",
    "reveal",
    "download",
    "record",
    "voiceover",
    "saveas",
    "template",
    "relink",
    "preview",
];
const BLOCKED: &[&str] = &["edit.undo", "edit.redo", "edit.editOriginal", "edit.pasteMedia"];
/// Commands whose effect is not part of the timeline summary the engine compares.
const INVISIBLE: &[&str] = &[
    "transcript.",
    "sequence.transcribe",
    "mixer.",
    "clipMixer.",
    "essentialSound.",
    "labels.",
    "metadata.",
    "tts.",
    "project.",
    "file.new",
    "sequence.normalize",
];
const PATH_KEYS: &[&str] = &[
    "path",
    "paths",
    "dir",
    "file",
    "files",
    "folder",
    "output",
    "destination",
];
const TIME_KEYS: &[&str] = &[
    "time",
    "start",
    "end",
    "delta",
    "duration",
    "sourceIn",
    "sourceOut",
    "in",
    "out",
    "offset",
    "mediaTime",
    "preroll",
    "postroll",
    "easeIn",
    "easeOut",
];

pub fn allowed(id: &str) -> bool {
    let lower = id.to_lowercase();
    if BLOCKED.contains(&id) || BLOCKED_WORDS.iter().any(|w| lower.contains(w)) {
        return false;
    }
    LISTED.contains(&id)
        || id
            .split_once('.')
            .is_some_and(|(space, _)| OPEN.contains(&space))
}
pub fn invisible(steps: &[Step]) -> bool {
    steps
        .iter()
        .any(|s| INVISIBLE.iter().any(|p| s.id.starts_with(p)))
}
fn looks_like_path(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('/') && s.len() > 1 && s[1..].contains('/')
        || s.starts_with("~/")
        || s.starts_with("\\\\")
        || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
}
fn seconds(s: &str) -> Option<f64> {
    s.strip_suffix('s')?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && n.abs() <= 864000.0)
}
fn tidy(key: &str, v: &mut Value) -> Result<()> {
    ensure!(
        !PATH_KEYS.contains(&key),
        "Native commands cannot take file locations ({key})"
    );
    match v {
        Value::String(s) => {
            ensure!(
                !looks_like_path(s),
                "Native commands cannot take file locations"
            );
            if TIME_KEYS.contains(&key) {
                if let Some(n) = seconds(s) {
                    *v = json!((n * TICKS).round() as i64);
                }
            }
        }
        Value::Array(rows) => {
            for r in rows {
                tidy(key, r)?;
            }
        }
        Value::Object(map) => {
            for (k, child) in map.iter_mut() {
                tidy(k, child)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validate model-written steps against the installed catalog and turn them into commands.
pub fn prepare(steps: &[Step]) -> Result<Vec<Value>> {
    ensure!(
        !steps.is_empty() && steps.len() <= 24,
        "Use between 1 and 24 native commands"
    );
    let known = catalog()?;
    steps
        .iter()
        .map(|s| {
            let def = known.iter().find(|c| c["id"] == s.id).with_context(|| {
                let near = search(&s.id, 5)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|c| c["id"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "Unknown FilmCraft command {}. Closest available: {near}",
                    s.id
                )
            })?;
            ensure!(
                allowed(&s.id),
                "{} is outside the editing commands the agent may run",
                s.id
            );
            let mut params = Value::Object(s.params.clone());
            for (k, v) in params.as_object_mut().unwrap().iter_mut() {
                tidy(k, v)?;
            }
            // Long analyses report back only when the batch waits for them.
            if def["params"].as_str().is_some_and(|p| p.contains("\"wait\""))
                && params.get("wait").is_none()
            {
                params["wait"] = json!(true);
            }
            Ok(command(&s.id, params))
        })
        .collect()
}

fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut current = String::new();
    let mut previous_lower = false;
    for ch in text.chars() {
        if !ch.is_alphanumeric() || (ch.is_uppercase() && previous_lower) {
            if current.len() >= 3 {
                out.push(current.to_lowercase());
            }
            current.clear();
        }
        if ch.is_alphanumeric() {
            current.push(ch);
        }
        previous_lower = ch.is_lowercase();
    }
    if current.len() >= 3 {
        out.push(current.to_lowercase());
    }
    out
}
fn related(a: &str, b: &str) -> bool {
    a == b || (a.len() >= 4 && b.len() >= 4 && (a.starts_with(b) || b.starts_with(a)))
}
/// Rank the commands the agent may run by how well they match a plain-language request.
pub fn search(query: &str, limit: usize) -> Result<Vec<Value>> {
    const COMMON: &[&str] = &[
        "the", "and", "for", "with", "from", "into", "that", "this", "clip", "clips", "then",
        "all", "use", "set", "add", "seconds", "second", "timeline", "command",
    ];
    let wanted: Vec<String> = words(query)
        .into_iter()
        .filter(|w| !COMMON.contains(&w.as_str()))
        .collect();
    let mut scored = vec![];
    for c in catalog()? {
        let id = c["id"].as_str().unwrap_or("");
        if !allowed(id) {
            continue;
        }
        let names = words(id);
        let labels = words(&format!(
            "{} {}",
            c["label"].as_str().unwrap_or(""),
            c["menu"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        ));
        let score: usize = wanted
            .iter()
            .map(|w| {
                if names.iter().any(|n| related(n, w)) {
                    3
                } else if labels.iter().any(|n| related(n, w)) {
                    1
                } else {
                    0
                }
            })
            .sum();
        if score > 0 || query.eq_ignore_ascii_case(id) {
            // Commands that take explicit targets are more use to an agent than the
            // keyboard variants that act on whatever is selected.
            let explicit = usize::from(c["params"].as_str().is_some_and(|p| p.len() > 2));
            scored.push((score + explicit, id.len(), c));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    Ok(scored
        .into_iter()
        .take(limit)
        .map(|(_, _, c)| json!({"id":c["id"],"label":c["label"],"params":c["params"]}))
        .collect())
}

/// Run commands against a throwaway copy and return what they reported. Nothing is kept.
pub fn query(project: &Path, steps: &[Step]) -> Result<Vec<Value>> {
    let scratch = tempfile::tempdir()?;
    editor::batch(
        Some(project),
        &scratch.path().join("query.fcproj"),
        &prepare(steps)?,
    )
}
pub fn brief(results: &[Value], limit: usize) -> String {
    let rows = results
        .iter()
        .map(|r| json!({"id":r["id"],"result":r["result"]}))
        .collect::<Vec<_>>();
    let mut text = Value::Array(rows).to_string();
    if text.len() > limit {
        let mut cut = limit;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("… (truncated)");
    }
    text
}

/// Program frames of a project at the given times, as base64 PNGs about 480 pixels wide.
pub fn frames(project: &Path, times: &[f64]) -> Result<Vec<String>> {
    let sequence: Value =
        serde_json::from_str(&editor::cli(Some(project), None, &["inspect", "sequence"], None)?)?;
    let width = sequence["settings"]["width"].as_f64().unwrap_or(1920.).max(16.);
    let scale = format!("{:.3}", (480. / width).clamp(0.05, 1.));
    let scratch = tempfile::tempdir()?;
    let mut out = vec![];
    for (i, t) in times.iter().enumerate() {
        ensure!(t.is_finite() && *t >= 0., "Invalid frame time");
        let png = scratch.path().join(format!("{i}.png"));
        editor::cli(
            Some(project),
            None,
            &[
                "render",
                "--seconds",
                &t.to_string(),
                "--scale",
                &scale,
                "--allow-offline",
                "--out",
                png.to_str().context("Invalid path")?,
            ],
            None,
        )?;
        out.push(base64::engine::general_purpose::STANDARD.encode(fs::read(&png)?));
    }
    Ok(out)
}
/// Frames of one media-bin item, before it is on the timeline.
pub fn source_frames(project: &Path, item: u64, times: &[f64]) -> Result<Vec<String>> {
    let scratch = tempfile::tempdir()?;
    let temp = scratch.path().join("source.fcproj");
    editor::batch(
        Some(project),
        &temp,
        &[command("file.newSequenceFromClip", json!({"items":[item]}))],
    )?;
    frames(&temp, times)
}
pub fn check_view(times: &[f64]) -> Result<()> {
    if times.is_empty() || times.len() > 6 {
        bail!("Ask for between 1 and 6 frame times")
    }
    Ok(())
}
