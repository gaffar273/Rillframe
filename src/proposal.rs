use crate::{
    agent, editor,
    model::Config,
    project::{Session, Task},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::fs;

pub fn render(s: &Session, config: Config) -> Result<Value> {
    let task = s.d.task.as_ref().context("Build an edit plan first")?;
    ensure!(
        task.stage < task.plan.len(),
        "Build the remaining plan before previewing"
    );
    let temp = tempfile::Builder::new()
        .prefix("preview-")
        .tempdir_in(&s.dir)?;
    let mut staged = Session::new(temp.path(), "Edit preview", Some(&s.current()))?;
    // The shadow needs its base revision and the lineage used by scene memory.
    // Previous revision media documents are never edited by a preview.
    fs::rename(
        staged.current(),
        staged.dir.join(&s.d.history[s.d.head].file),
    )?;
    staged.d.history = s.d.history.clone();
    staged.d.head = s.d.head;
    staged.d.archive = s.d.archive.clone();
    staged.d.task = Some(task.clone());
    staged.save()?;
    agent::run_in(&mut staged, config, false, &s.dir, true)?;
    if let Some(active) = staged.d.task.as_ref() {
        anyhow::bail!(
            "Preview paused. {} Add direction to the saved plan.",
            active.feedback
        );
    }
    let finished = staged.d.archive.last().context("Missing reviewed plan")?;
    ensure!(
        finished["result"] == "Awaiting editor review",
        "Preview is incomplete"
    );
    let steps = finished["task"]["steps"]
        .as_array()
        .context("Missing verified edits")?;
    let changes = steps
        .get(task.steps.len()..)
        .context("Missing preview changes")?;
    ensure!(!changes.is_empty(), "Preview has no changes");
    let at = |step: &Value| {
        let clip_start = step.pointer("/affected/0/start").and_then(Value::as_f64);
        if step["action"]["op"] == "effect" {
            clip_start.unwrap_or(0.) + step["action"]["at"].as_f64().unwrap_or(0.)
        } else {
            step["action"]["at"]
                .as_f64()
                .or(clip_start)
                .or(task.focus["at"].as_f64())
                .unwrap_or(0.)
        }
    };
    let mut batch = vec![];
    let mut reviewed = vec![];
    for step in changes {
        let revision = step["revision"]
            .as_u64()
            .context("Missing preview revision")? as usize;
        let parent = staged.d.history[revision]
            .parent
            .context("Missing previous preview revision")?;
        let before = editor::inspect(&staged.dir.join(&staged.d.history[parent].file))?;
        let action = serde_json::from_value(step["action"].clone())?;
        let parent_path = staged.dir.join(&staged.d.history[parent].file);
        let changed_path = staged.dir.join(&staged.d.history[revision].file);
        let mut row = json!({"summary":step["summary"],"at":at(step),"sourceEvidence":step["sourceEvidence"]});
        match &action {
            editor::Action::MatchColor { at, reference, .. } => {
                row["color"] = json!({"before":crate::measure::color_delta(&parent_path,*at,*reference)?,"after":crate::measure::color_delta(&changed_path,*at,*reference)?});
            }
            editor::Action::TrackLevel { .. }
            | editor::Action::PlaceAudio { .. }
            | editor::Action::DuckTrack { .. }
            | editor::Action::Gain { .. } => {
                let duration = editor::inspect(&changed_path)?["duration"]
                    .as_f64()
                    .context("Missing sequence duration")?;
                let mut anchor = at(step);
                if let editor::Action::TrackLevel { track, .. } = &action {
                    // A track can start hours after zero. Audition an occupied
                    // part of this strip, using the playhead when it is inside.
                    let mut ranges = before["clips"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|c| {
                            c["track"] == *track
                                || (track == "Mix"
                                    && c["track"].as_str().is_some_and(|t| t.starts_with('A')))
                        })
                        .filter_map(|c| Some((c["start"].as_f64()?, c["end"].as_f64()?)));
                    if let Some(point) = ranges
                        .by_ref()
                        .filter(|(a, b)| b > a)
                        .map(|(a, b)| {
                            if anchor >= a && anchor < b {
                                anchor
                            } else {
                                a + (b - a).min(2.) / 2.
                            }
                        })
                        .min_by(|a, b| (a - anchor).abs().total_cmp(&(b - anchor).abs()))
                    {
                        anchor = point;
                    }
                }
                let start = anchor.max(0.).min((duration - 1.).max(0.));
                row["at"] = json!(start);
                let end = (start + 3.).min(duration);
                let old_end = end.min(before["duration"].as_f64().unwrap_or(0.));
                if old_end > start {
                    row["mixBefore"] = crate::measure::mix(&parent_path, start, old_end)?;
                }
                row["mixAfter"] = crate::measure::mix(&changed_path, start, end)?;
            }
            _ => {}
        }
        reviewed.push(row);
        batch.extend(editor::commands(&action, &before)?);
    }
    let video = excerpt(
        &staged,
        reviewed[0]["at"].as_f64().context("Missing preview time")?,
    )?;
    fs::write(
        temp.path().join("proposal.json"),
        serde_json::to_vec(&json!({"base":s.d.history[s.d.head].file,"task":task,"batch":batch}))?,
    )?;
    let result = json!({"preview":temp.path().file_name().and_then(|n|n.to_str()).context("Invalid preview name")?,"path":video["path"],"start":video["start"],"end":video["end"],"steps":reviewed});
    drop(staged);
    let _ = temp.keep();
    Ok(result)
}

fn preview_dir(s: &Session, token: &str) -> Result<std::path::PathBuf> {
    let suffix = token.strip_prefix("preview-").context("Invalid preview")?;
    ensure!(
        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric()),
        "Invalid preview"
    );
    Ok(s.dir.join(token))
}

fn excerpt(staged: &Session, at: f64) -> Result<Value> {
    let duration = editor::inspect(&staged.current())?["duration"]
        .as_f64()
        .unwrap_or(0.);
    ensure!(
        duration > 0. && at.is_finite(),
        "The preview needs a playable sequence and a valid time"
    );
    let start = (at - 1.).max(0.).min((duration - 2.).max(0.));
    let end = (start + 12.).min(duration);
    let path = staged.dir.join(format!("preview-{}.mp4", start.to_bits()));
    if !path.is_file() {
        let partial = tempfile::tempdir_in(&staged.dir)?;
        let file = partial.path().join("range.mp4");
        editor::cli(
            Some(&staged.current()),
            None,
            &[
                "export",
                file.to_str().context("Invalid preview path")?,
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
        )?;
        fs::rename(file, &path)?;
    }
    Ok(json!({"path":path,"start":start,"end":end}))
}

pub fn preview_range(s: &Session, token: &str, at: f64) -> Result<Value> {
    let staged = Session::open(&preview_dir(s, token)?)?;
    excerpt(&staged, at)
}

pub fn resolve(s: &mut Session, token: &str, accept: bool) -> Result<()> {
    let dir = preview_dir(s, token)?;
    let proposal: Value = serde_json::from_slice(&fs::read(dir.join("proposal.json"))?)?;
    if accept {
        ensure!(
            proposal["base"] == s.d.history[s.d.head].file && proposal["task"] == json!(s.d.task),
            "The revision or plan has changed. Preview the current plan before applying it."
        );
        // The preview was built from verified shot choices. Their sources must still be the files
        // that were read, and their destinations must still be where they were checked.
        let pending = s.d.task.as_ref().context("Missing original plan")?;
        let now = editor::inspect(&s.current())?;
        for binding in pending.bindings.iter().skip(pending.stage).filter(|b| !b.is_null()) {
            crate::shots::revalidate(s, &now, binding)?;
        }
        let stage = Session::open(&dir)?;
        let mut task: Task = serde_json::from_value(
            stage
                .d
                .archive
                .last()
                .context("Preview has no finished task")?["task"]
                .clone(),
        )?;
        let original = s.d.task.as_ref().context("Missing original plan")?;
        let revision = s.d.history.len();
        for step in task.steps.iter_mut().skip(original.steps.len()) {
            step["revision"] = json!(revision);
        }
        for review in task.reviews.iter_mut().skip(original.reviews.len()) {
            review["revision"] = json!(revision);
        }
        task.reviews.push(json!({"verdict":"pass","finding":"Editor accepted the rendered preview.","revision":revision}));
        let p = s.fresh();
        if let Some(live) = crate::live::active() {
            live.edit(
                &s.current(),
                &p,
                proposal["batch"]
                    .as_array()
                    .context("Missing preview actions")?,
            )?;
            ensure!(
                editor::inspect(&p)? == editor::inspect(&stage.current())?,
                "Live edit differs from preview"
            );
        } else {
            editor::save_copy(&stage.current(), &p)?;
        }
        s.record(&p, "Accepted edit preview");
        s.d.task = Some(task);
        s.finish("Completed")?;
    }
    // Only generated preview files belong to this directory.
    fs::remove_dir_all(dir)?;
    Ok(())
}
