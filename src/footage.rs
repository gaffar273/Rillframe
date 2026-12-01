use crate::{
    agent::emit,
    editor,
    model::{Config, Model},
    project::Session,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, File},
    hash::{Hash, Hasher},
    path::Path,
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Excerpt {
    pub item: u64,
    pub start: f64,
    pub end: f64,
    pub picture: String,
    pub dialogue: String,
}
#[derive(Default, Serialize, Deserialize)]
struct SourceLog {
    boundaries: Vec<f64>,
    pictures: Vec<String>,
    #[serde(default)]
    words: Vec<Value>,
    #[serde(default)]
    transcribed: bool,
}
fn save(path: &Path, log: &SourceLog) -> Result<()> {
    let temp = tempfile::NamedTempFile::new_in(path.parent().context("Missing cache folder")?)?;
    serde_json::to_writer(temp.as_file(), log)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn seconds(ticks: &Value) -> f64 {
    ticks.as_f64().unwrap_or_default() / editor::TICKS
}

fn boundaries(cuts: &Value, duration: f64) -> Vec<f64> {
    let mut stops: Vec<_> = cuts
        .as_array()
        .into_iter()
        .flatten()
        .map(seconds)
        .filter(|t| *t > 0. && *t < duration)
        .collect();
    stops.sort_by(f64::total_cmp);
    stops.dedup();
    stops.push(duration);
    let mut edges = vec![0.];
    for stop in stops {
        let mut start = *edges.last().unwrap();
        while start + 8. < stop {
            start += 8.;
            edges.push(start);
        }
        edges.push(stop);
    }
    edges
}

// Keep dialogue available even with a text-only planner. Words on a source
// transcript are in source ticks, independent of placements on the timeline.
#[derive(Default)]
pub struct Footage {
    pub excerpts: Vec<Excerpt>,
    pub speech: std::collections::BTreeMap<u64, Vec<Excerpt>>,
}

impl Footage {
    fn add_words(&mut self, item: u64, words: &[Value]) {
        let cues = crate::dialogue::word_cues(item, words);
        if cues.is_empty() {
            return;
        }
        let mut remaining = cues.as_slice();
        while !remaining.is_empty() {
            let max = remaining.len().min(20);
            let count = remaining[..max]
                .windows(2)
                .position(|pair| pair[1].start > pair[0].end + 1.5)
                .map_or(max, |i| i + 1);
            let (span, rest) = remaining.split_at(count);
            self.excerpts.push(Excerpt {
                item,
                start: span[0].start,
                end: span[count - 1].end,
                picture: String::new(),
                dialogue: span
                    .iter()
                    .map(|e| e.dialogue.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            });
            remaining = rest;
        }
        self.speech.insert(item, cues);
    }
}

pub fn collect(
    s: &Session,
    timeline: &Value,
    config: &Config,
    model: &Model,
    workspace: &Path,
) -> Result<Footage> {
    let native: Value = serde_json::from_reader(File::open(s.current())?)?;
    let project = &native["project"];
    let cache = workspace.join("footage-index");
    let mut out = Footage::default();
    ensure!(
        !config.analyze_footage || model.vision,
        "Analyzing source footage requires a vision-capable model"
    );
    let speech = if config.analyze_footage {
        fs::create_dir_all(&cache)?;
        let info: Value = serde_json::from_str(&editor::cli(
            None,
            None,
            &["exec", "transcript.models"],
            None,
        )?)?;
        info["models"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| info["available"] == true && m["installed"] == true)
            .and_then(|m| m["id"].as_str())
            .map(str::to_owned)
    } else {
        None
    };
    for media in timeline["media"].as_array().context("Missing sources")? {
        if workspace.join("pause.request").exists() {
            break;
        }
        let id = media["id"].as_u64().context("Invalid source ID")?;
        let key = id.to_string();
        let words = project["transcripts"][&key]["words"].as_array();
        if let Some(words) = words {
            out.add_words(id, words);
        }
        let native_media = &project["items"][&key]["kind"]["Media"];
        let sidecar = if words.is_none_or(Vec::is_empty) && config.subtitles {
            crate::dialogue::sidecar(
                &s.dir,
                native_media,
                id,
                media["duration"].as_f64().unwrap_or_default(),
            )?
        } else {
            vec![]
        };
        let has_dialogue = !sidecar.is_empty() || words.is_some_and(|w| !w.is_empty());
        if !sidecar.is_empty() {
            out.excerpts.extend_from_slice(&sidecar);
            out.speech.insert(id, sidecar);
        }
        if !config.analyze_footage {
            continue;
        }

        let Some(path) = native_media
            .pointer("/media/File/path")
            .and_then(Value::as_str)
        else {
            continue;
        };
        let path = s.dir.join(path);
        let Ok(stat) = path.metadata() else {
            emit(&format!("Source {} is offline", media["name"]));
            continue;
        };
        let duration = media["duration"].as_f64().unwrap_or(0.);
        if duration <= 0. {
            continue;
        }
        let mut hash = DefaultHasher::new();
        (
            path.canonicalize().unwrap_or(path),
            stat.len(),
            stat.modified().ok(),
            native_media["identity"].to_string(),
            native_media["interpret"].to_string(),
            duration.to_bits(),
            &config.base,
            &config.model,
            &config.gguf,
            &config.mode,
        )
            .hash(&mut hash);
        let file = cache.join(format!("{:016x}.json", hash.finish()));
        let mut log: SourceLog = File::open(&file)
            .ok()
            .and_then(|f| serde_json::from_reader(f).ok())
            .unwrap_or_default();
        let visual = media["type"] == "Movie";
        let needs_picture =
            visual && (log.boundaries.is_empty() || log.pictures.len() + 1 < log.boundaries.len());
        let needs_speech = speech.is_some()
            && !has_dialogue
            && !log.transcribed
            && native_media
                .pointer("/info/audio_streams")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
        if needs_picture || needs_speech {
            emit(&format!("Reading source {}", media["name"]));
            let temp = tempfile::tempdir_in(&s.dir)?;
            let seq = temp.path().join("source.fcproj");
            let result: Value = serde_json::from_str(&editor::cli(
                Some(&s.current()),
                Some(&seq),
                &[
                    "exec",
                    "file.newSequenceFromClip",
                    &json!({"items":[id]}).to_string(),
                ],
                None,
            )?)?;
            if needs_speech {
                let spoken = temp.path().join("transcript.fcproj");
                editor::cli(
                    Some(&seq),
                    Some(&spoken),
                    &[
                        "exec",
                        "transcript.generate",
                        &json!({"items":[id],"model":speech,"language":"auto"}).to_string(),
                    ],
                    None,
                )?;
                let doc: Value = serde_json::from_reader(File::open(spoken)?)?;
                log.words = doc["project"]["transcripts"][&key]["words"]
                    .as_array()
                    .context("Speech engine produced no source transcript")?
                    .clone();
                log.transcribed = true;
                save(&file, &log)?;
            }
            if needs_picture {
                if log.boundaries.is_empty() {
                    let clip = result["clips"][0]
                        .as_u64()
                        .context("Missing source video clip")?;
                    let detection: Value = serde_json::from_str(&editor::cli(Some(&seq),None,&["exec","clip.sceneEditDetection",
                        &json!({"clips":[clip],"wait":true,"applyCuts":false,"generateMarkers":true}).to_string()],None)?)?;
                    log.boundaries = boundaries(&detection["clips"][0]["mediaCuts"], duration);
                    save(&file, &log)?;
                }
                let info = &native_media["info"]["video"];
                let size = info["width"]
                    .as_f64()
                    .unwrap_or(1280.)
                    .max(info["height"].as_f64().unwrap_or(720.));
                let scale = (448. / size).min(1.).to_string();
                for pair in log.boundaries.windows(2).skip(log.pictures.len()) {
                    if workspace.join("pause.request").exists() {
                        break;
                    }
                    let png = temp.path().join("frame.png");
                    let mut frames = vec![];
                    for fraction in [0.25, 0.75] {
                        let fps = &info["frame_rate"];
                        let frame = fps["den"].as_f64().unwrap_or(1.)
                            / fps["num"].as_f64().unwrap_or(24.).max(1.);
                        let t = (pair[0] + (pair[1] - pair[0]) * fraction)
                            .min((duration - frame).max(0.));
                        editor::cli(
                            Some(&seq),
                            None,
                            &[
                                "render",
                                "--seconds",
                                &t.to_string(),
                                "--scale",
                                &scale,
                                "--out",
                                png.to_str().context("Invalid frame path")?,
                            ],
                            None,
                        )?;
                        frames.push((t, fs::read(&png)?));
                    }
                    let description = model
                        .describe_frames(&frames)
                        .context("Could not read source frames with the selected vision model")?;
                    log.pictures.push(description);
                    save(&file, &log)?;
                }
            }
        }
        if !has_dialogue {
            out.add_words(id, &log.words);
        }
        for (pair, picture) in log.boundaries.windows(2).zip(log.pictures) {
            out.excerpts.push(Excerpt {
                item: id,
                start: pair[0],
                end: pair[1],
                picture,
                dialogue: String::new(),
            });
        }
    }
    Ok(out)
}

pub fn shortlist<'a>(excerpts: &'a [Excerpt], query: &str, offset: usize) -> Vec<&'a Excerpt> {
    let query = query.to_lowercase();
    let terms: std::collections::HashSet<_> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.len() > 2)
        .collect();
    // Words specific to a few shots carry more information than words common
    // to every description. The planner can also request a different search.
    let hits: Vec<Vec<_>> = excerpts
        .iter()
        .map(|e| {
            let text = format!("{} {}", e.picture, e.dialogue).to_lowercase();
            text.split(|c: char| !c.is_alphanumeric())
                .filter_map(|word| terms.get(word).copied())
                .collect::<std::collections::HashSet<_>>()
                .into_iter()
                .collect()
        })
        .collect();
    let mut counts = std::collections::HashMap::new();
    for term in hits.iter().flatten() {
        *counts.entry(term).or_insert(0usize) += 1;
    }
    let mut ranked: Vec<_> = (0..excerpts.len()).collect();
    ranked.sort_by_cached_key(|&index| {
        std::cmp::Reverse(
            hits[index]
                .iter()
                .map(|t| 1_000_000 / counts[t])
                .sum::<usize>(),
        )
    });
    ranked
        .into_iter()
        .skip(offset)
        .take(16)
        .map(|i| &excerpts[i])
        .collect()
}

pub struct Choice {
    pub dialogue: bool,
    pub label: String,
    pub item: u64,
    pub range: Option<(f64, f64)>,
}

pub fn choices(shortlist: &[&Excerpt], media: &Value, query: &str) -> Vec<Choice> {
    let mut choices: Vec<_> = shortlist
        .iter()
        .map(|e| {
            let description = if e.picture.is_empty() {
                &e.dialogue
            } else {
                &e.picture
            };
            let summary: String = description.chars().take(96).collect();
            Choice {
                dialogue: !e.dialogue.is_empty(),
                label: format!(
                    "{} [item {}, {:.3}-{:.3}s]",
                    summary, e.item, e.start, e.end
                ),
                item: e.item,
                range: Some((e.start, e.end)),
            }
        })
        .collect();
    for row in media.as_array().into_iter().flatten() {
        let Some(item) = row["id"].as_u64() else {
            continue;
        };
        let name = row["name"].as_str().unwrap_or("");
        if !choices.iter().any(|c| c.item == item)
            || query.to_lowercase().contains(&name.to_lowercase())
        {
            choices.push(Choice {
                dialogue: false,
                label: format!("{} [item {}]", name, item),
                item,
                range: None,
            });
        }
    }
    choices
}

pub fn supporting<'a>(
    excerpts: &'a [Excerpt],
    action: &editor::Action,
    view: &Value,
) -> Vec<&'a Excerpt> {
    let (item, start, duration) = match action {
        editor::Action::ReplacePicture { clip, item, source } => {
            let Ok(c) = crate::finishing::clip(view, *clip) else {
                return Vec::new();
            };
            (
                *item,
                *source,
                c["sourceOut"].as_f64().unwrap_or_default()
                    - c["sourceIn"].as_f64().unwrap_or_default(),
            )
        }
        editor::Action::Place {
            item,
            source,
            duration,
            ..
        } => (*item, source.unwrap_or(0.), *duration),
        editor::Action::Cutaway {
            item,
            source,
            duration,
            ..
        } => (*item, *source, *duration),
        _ => return Vec::new(),
    };
    excerpts
        .iter()
        .filter(|e| e.item == item && e.end > start && e.start < start + duration)
        .take(6)
        .collect()
}
