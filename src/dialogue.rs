use crate::{editor, footage::Excerpt, project::Session};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{fs, path::Path};

fn timestamp(value: &str) -> Option<f64> {
    let normalized = value.replace(',', ".");
    let mut parts = normalized.split(':').rev();
    let seconds = parts.next()?.parse::<f64>().ok()?;
    let minute = parts.next()?.parse::<u32>().ok()?;
    let hour = parts.next().map(str::parse::<u32>).transpose().ok()?;
    (parts.next().is_none() && (0.0..60.).contains(&seconds) && minute < 60)
        .then_some(f64::from(hour.unwrap_or(0)) * 3600. + f64::from(minute) * 60. + seconds)
}

fn plain_text(lines: &str) -> String {
    let mut tag = false;
    let mut text = String::new();
    for c in lines.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag => text.push(c),
            _ => (),
        }
    }
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn sidecar(dir: &Path, media: &Value, item: u64, duration: f64) -> Result<Vec<Excerpt>> {
    let Some(source) = media.pointer("/media/File/path").and_then(Value::as_str) else {
        return Ok(vec![]);
    };
    let base = dir.join(source);
    let Some(path) = ["vtt", "srt"]
        .iter()
        .map(|ext| base.with_extension(ext))
        .find(|p| p.is_file())
    else {
        return Ok(vec![]);
    };
    let data = fs::read_to_string(&path)
        .with_context(|| format!("Cannot read UTF-8 source subtitles {}", path.display()))?;
    let normalized = data
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut cues = vec![];
    for block in normalized.split("\n\n") {
        let mut lines = block.lines();
        let Some(timing) = lines.find(|line| line.contains("-->")) else {
            continue;
        };
        let (a, b) = timing.split_once("-->").unwrap();
        let (Some(start), Some(end)) = (
            timestamp(a.trim()),
            b.split_whitespace().next().and_then(timestamp),
        ) else {
            continue;
        };
        let end = end.min(duration);
        let dialogue = plain_text(&lines.collect::<Vec<_>>().join(" "));
        if start < end && !dialogue.is_empty() {
            cues.push(Excerpt {
                item,
                start,
                end,
                picture: String::new(),
                dialogue,
            });
        }
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(cues)
}

fn tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

// Match across adjacent cues and retain the source's timestamp resolution.
pub fn matches(cues: &[Excerpt], phrase: &str, limit: usize) -> Vec<Excerpt> {
    let needle = tokens(phrase);
    if limit == 0 || needle.is_empty() {
        return vec![];
    }
    let words: Vec<_> = cues
        .iter()
        .enumerate()
        .flat_map(|(i, c)| tokens(&c.dialogue).into_iter().map(move |w| (w, i)))
        .collect();
    let mut found = vec![];
    let mut last = None;
    for window in words.windows(needle.len()) {
        if !window.iter().map(|(t, _)| t).eq(needle.iter()) {
            continue;
        }
        let first = window[0].1;
        let end = window.last().unwrap().1;
        if last == Some((first, end))
            || cues[first..=end]
                .windows(2)
                .any(|p| p[1].start > p[0].end + 1.5)
        {
            continue;
        }
        let mut e = cues[first].clone();
        e.end = cues[first..=end]
            .iter()
            .map(|c| c.end)
            .fold(e.end, f64::max);
        e.dialogue = cues[first..=end]
            .iter()
            .map(|c| c.dialogue.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        found.push(e);
        last = Some((first, end));
        if found.len() == limit {
            break;
        }
    }
    found
}

pub fn word_cues(item: u64, words: &[Value]) -> Vec<Excerpt> {
    words
        .iter()
        .filter_map(|word| {
            let start = word["start"].as_f64()? / editor::TICKS;
            let end = word["end"].as_f64()? / editor::TICKS;
            let text = word["text"].as_str()?.trim();
            (end >= start && !text.is_empty()).then(|| Excerpt {
                item,
                start,
                end,
                dialogue: text.to_owned(),
                picture: String::new(),
            })
        })
        .collect()
}

pub fn search(s: &Session, phrase: &str, subtitles: bool) -> Result<Vec<Excerpt>> {
    ensure!(
        !tokens(phrase).is_empty() && phrase.len() <= 600,
        "Enter a spoken phrase (up to 600 bytes)"
    );
    let doc: Value = serde_json::from_reader(fs::File::open(s.current())?)?;
    let project = &doc["project"];
    let mut out = vec![];
    for (key, source) in project["items"]
        .as_object()
        .context("Missing project items")?
    {
        let item = key.parse::<u64>()?;
        let media = &source["kind"]["Media"];
        let duration = media["info"]["duration"].as_f64().unwrap_or(0.) / editor::TICKS;
        let mut cues = project["transcripts"][key]["words"]
            .as_array()
            .map(|words| word_cues(item, words))
            .unwrap_or_default();
        if cues.is_empty() && subtitles {
            cues = sidecar(&s.dir, media, item, duration)?;
        }
        out.extend(matches(&cues, phrase, 64 - out.len()));
        if out.len() >= 64 {
            break;
        }
    }
    Ok(out)
}

/// Generate a FilmCraft source transcript, independent of sequence placements.
/// Overlapping windows keep recognition memory bounded on multi-hour sources.
pub fn transcribe(s: &mut Session, item: u64, cli: &Path, model: &Path) -> Result<()> {
    s.idle()?;
    ensure!(
        cli.is_file() && model.is_file(),
        "Select whisper-cli and a whisper.cpp model"
    );
    let doc: Value = serde_json::from_reader(fs::File::open(s.current())?)?;
    let key = item.to_string();
    let project = &doc["project"];
    ensure!(
        project["transcripts"][&key]["words"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "This source already has a transcript"
    );
    let media = &project["items"][&key]["kind"]["Media"];
    ensure!(
        media["info"]["audio_streams"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "Select a source with an audio stream"
    );
    let duration = media["info"]["duration"]
        .as_f64()
        .context("Missing source duration")?
        / editor::TICKS;
    let temp = tempfile::tempdir_in(&s.dir)?;
    let sequence = temp.path().join("source.fcproj");
    editor::cli(
        Some(&s.current()),
        Some(&sequence),
        &[
            "exec",
            "file.newSequenceFromClip",
            &json!({"items":[item]}).to_string(),
        ],
        None,
    )?;
    let wav = temp.path().join("source.wav");
    let output = temp.path().join("speech");
    let mut start = 0.0_f64;
    let mut words = Vec::new();
    let mut language = String::from("auto");
    while start < duration {
        let end = (start + 300.).min(duration);
        let input_start = (start - 2.).max(0.);
        let input_end = (end + 2.).min(duration);
        crate::agent::emit(&format!(
            "Transcribing source {:.0} to {:.0} seconds of {:.0}",
            start, end, duration
        ));
        editor::cli(
            Some(&sequence),
            None,
            &[
                "export",
                wav.to_str().context("Invalid audio path")?,
                "--format",
                "wav",
                "--settings",
                r#"{"audio":{"sample_rate":16000,"channels":1,"bits":16}}"#,
                "--start",
                &input_start.to_string(),
                "--end",
                &input_end.to_string(),
            ],
            None,
        )?;
        let result = editor::hidden(cli)
            .arg("-m")
            .arg(model)
            .arg("-f")
            .arg(&wav)
            .args(["-l", "auto", "-oj", "-ml", "1", "-sow", "-of"])
            .arg(&output)
            .output()
            .context("Could not run whisper-cli")?;
        ensure!(
            result.status.success(),
            "Speech recognition failed: {}",
            String::from_utf8_lossy(&result.stderr)
                .lines()
                .last()
                .unwrap_or("whisper-cli exited")
        );
        let result_file = output.with_extension("json");
        let speech: Value = serde_json::from_reader(
            fs::File::open(&result_file).context("Missing whisper.cpp transcript")?,
        )?;
        fs::remove_file(result_file)?;
        if let Some(l) = speech["result"]["language"].as_str() {
            language = l.to_owned();
        }
        for segment in speech["transcription"]
            .as_array()
            .context("Missing speech segments")?
        {
            let text = segment["text"].as_str().unwrap_or("").trim();
            let a = input_start
                + segment["offsets"]["from"]
                    .as_f64()
                    .context("Missing speech start")?
                    / 1000.;
            let b = (input_start
                + segment["offsets"]["to"]
                    .as_f64()
                    .context("Missing speech end")?
                    / 1000.)
                .min(duration);
            let middle = (a + b) / 2.;
            if text.is_empty() || a >= b || middle < start || middle >= end {
                continue;
            }
            words.push(serde_json::json!({"text":text,"start":(a*editor::TICKS).round() as i64,"end":(b*editor::TICKS).round() as i64}));
        }
        start = end;
    }
    ensure!(
        !words.is_empty(),
        "Speech recognition returned no timed words"
    );
    s.edit(
        &[editor::command(
            "transcript.set",
            serde_json::json!({"item":item,"transcript":{
        "language":language,"speakers":[],"words":words}}),
        )],
        "Transcribed source audio",
        None,
        None,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_srt_and_webvtt_matches_across_cues_but_not_long_pauses() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let media = json!({"media":{"File":{"path":"take.mp4"}}});
        for (ext, dec) in [("vtt", "."), ("srt", ",")] {
            let path = folder.path().join(format!("take.{ext}"));
            let content = format!("\u{feff}{}\r\n\r\n1\r\n00:00:01{dec}500 --> 00:00:02{dec}500\r\n<i>Wide</i> shot\r\n\r\n2\r\n00:00:02{dec}500 --> 00:00:04{dec}000\r\nof the café.\r\n\r\n3\r\n00:00:08{dec}000 --> 00:00:09{dec}000\r\nNext scene.",if ext=="vtt" {"WEBVTT"} else {""});
            fs::write(&path, content)?;
            let cues = sidecar(folder.path(), &media, 7, 8.9)?;
            assert_eq!(cues.len(), 3);
            let hits = matches(&cues, "SHOT of the CAFÉ!", 1);
            assert_eq!(hits.len(), 1);
            assert_eq!((hits[0].item, hits[0].start, hits[0].end), (7, 1.5, 4.0));
            assert_eq!(cues[2].end, 8.9);
            assert!(matches(&cues, "café next", 4).is_empty());
            fs::remove_file(path)?;
        }
        Ok(())
    }

    #[test]
    fn uses_individual_word_timings_for_an_exact_native_quote() {
        let words= ["before","choose","me","after"].iter().enumerate()
            .map(|(i, text)|json!({"text":text,"start":i as f64 * editor::TICKS,"end":(i as f64+0.5)*editor::TICKS}))
            .collect::<Vec<_>>();
        let hits = matches(&word_cues(12, &words), "choose me", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].start, hits[0].end), (1.0, 2.5));
    }
}
