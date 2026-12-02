use crate::editor;
use anyhow::{bail, ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn uid() -> String {
    Uuid::new_v4().simple().to_string()
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Revision {
    pub file: String,
    #[serde(default)]
    pub parent: Option<usize>,
    pub label: String,
    pub at: u64,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Task {
    pub brief: String,
    #[serde(default)]
    pub focus: Value,
    #[serde(default)]
    pub directions: Vec<Value>,
    #[serde(default)]
    pub edit_scope: Option<String>,
    pub plan: Vec<String>,
    #[serde(default)]
    pub operations: Vec<String>,
    #[serde(default)]
    pub shots: Vec<Option<editor::Action>>,
    #[serde(default)]
    pub shot_evidence: Vec<Value>,
    /// For picture steps: the verified binding (destination, source file and interval, and what
    /// was read there), aligned with `plan`. Preview, execution and acceptance consume it.
    #[serde(default)]
    pub bindings: Vec<Value>,
    /// Sources already checked and rejected for this brief, so they are not read again.
    #[serde(default)]
    pub attempts: Vec<Value>,
    /// The decision the engine needs from the user, with frames to show when it has them.
    #[serde(default)]
    pub question: Value,
    pub stage: usize,
    pub steps: Vec<Value>,
    pub feedback: String,
    pub offset: usize,
    pub started: u64,
    #[serde(default)]
    pub reviewing: bool,
    #[serde(default)]
    pub reviews: Vec<Value>,
    #[serde(default)]
    pub repair_passes: usize,
    /// What the model looked up while working on the current step.
    #[serde(default)]
    pub notes: Vec<Value>,
    /// Frames the model asked to see before its next reply.
    #[serde(default)]
    pub views: Vec<Value>,
    #[serde(default)]
    pub probes: usize,
}
#[derive(Serialize, Deserialize)]
pub struct Document {
    pub version: u8,
    pub name: String,
    pub head: usize,
    pub history: Vec<Revision>,
    pub task: Option<Task>,
    pub archive: Vec<Value>,
    #[serde(default)]
    pub draft: String,
    /// Which editor owns the timeline: "filmcraft" (also every project saved before this
    /// field existed) or "resolve".
    #[serde(default)]
    pub editor: String,
    /// For Resolve projects: the Resolve project and timeline, and the last view read from it.
    #[serde(default)]
    pub resolve: Value,
    /// Exports started from this project, newest last, so a failed one can be retried.
    #[serde(default)]
    pub exports: Vec<Value>,
}
impl Document {
    pub fn is_resolve(&self) -> bool {
        self.editor == "resolve"
    }
}
pub struct Session {
    pub dir: PathBuf,
    pub d: Document,
    _lock: File,
}
fn lock(dir: &Path) -> Result<File> {
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(".writer"))?;
    // A quick background read (a status refresh, a preview frame) may hold the project for a
    // moment; wait for it rather than fail the user's action.
    let started = std::time::Instant::now();
    loop {
        match f.try_lock_exclusive() {
            Ok(()) => return Ok(f),
            Err(_) if started.elapsed() < std::time::Duration::from_secs(4) => {
                std::thread::sleep(std::time::Duration::from_millis(40))
            }
            Err(e) => return Err(e).context("This project is busy with another operation. Wait for it to finish, then try again"),
        }
    }
}
impl Session {
    pub fn new(dir: &Path, name: &str, existing: Option<&Path>) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let guard = lock(dir)?;
        ensure!(!dir.join("session.json").exists(), "Session already exists");
        let mut s = Self {
            dir: dir.to_owned(),
            _lock: guard,
            d: Document {
                version: 1,
                name: name.into(),
                head: 0,
                history: vec![],
                task: None,
                archive: vec![],
                draft: String::new(),
                editor: "filmcraft".into(),
                resolve: Value::Null,
                exports: vec![],
            },
        };
        let path = s.fresh();
        if let Some(p) = existing {
            editor::save_copy(p, &path)?;
        } else {
            editor::batch(
                None,
                &path,
                &[editor::command(
                    "file.newSequence",
                    json!({"name":name,"width":1920,"height":1080,"fps":24}),
                )],
            )?;
        }
        editor::inspect(&path)?;
        s.record(&path, "Created session");
        s.save()?;
        Ok(s)
    }
    /// A project whose timeline lives in DaVinci Resolve. Nothing here needs FilmCraft, and
    /// Resolve does not have to be running: the Resolve project is made on first connection.
    pub fn new_resolve(dir: &Path, name: &str, resolve_project: Option<&str>) -> Result<Self> {
        ensure!(!name.trim().is_empty(), "Name the project");
        fs::create_dir_all(dir)?;
        let guard = lock(dir)?;
        ensure!(!dir.join("session.json").exists(), "Session already exists");
        let s = Self {
            dir: dir.to_owned(),
            _lock: guard,
            d: Document {
                version: 1,
                name: name.into(),
                head: 0,
                history: vec![],
                task: None,
                archive: vec![],
                draft: String::new(),
                editor: "resolve".into(),
                resolve: json!({"project":resolve_project.unwrap_or(name),"created":resolve_project.is_some()}),
                exports: vec![],
            },
        };
        s.save()?;
        Ok(s)
    }
    pub fn open(dir: &Path) -> Result<Self> {
        let guard = lock(dir)?;
        let d: Document = serde_json::from_reader(File::open(dir.join("session.json"))?)?;
        ensure!(
            d.version == 1 && (d.is_resolve() || d.head < d.history.len()),
            "Invalid session manifest"
        );
        if d.is_resolve() {
            return Ok(Self {
                dir: dir.to_owned(),
                d,
                _lock: guard,
            });
        }
        for r in &d.history {
            ensure!(
                Path::new(&r.file).file_name().and_then(|v| v.to_str()) == Some(&r.file)
                    && r.file.ends_with(".fcproj"),
                "Invalid revision path"
            );
        }
        let s = Self {
            dir: dir.to_owned(),
            d,
            _lock: guard,
        };
        ensure!(s.current().is_file(), "Current revision file is missing");
        Ok(s)
    }
    pub fn save(&self) -> Result<()> {
        let mut f = NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer(&mut f, &self.d)?;
        f.flush()?;
        f.as_file().sync_all()?;
        f.persist(self.dir.join("session.json"))?;
        Ok(())
    }
    pub fn current(&self) -> PathBuf {
        self.dir.join(&self.d.history[self.d.head].file)
    }
    pub fn fresh(&self) -> PathBuf {
        self.dir.join(format!("{}.fcproj", uid()))
    }
    pub(crate) fn record(&mut self, p: &Path, label: &str) {
        self.d.history.push(Revision {
            parent: (!self.d.history.is_empty()).then_some(self.d.head),
            file: p.file_name().unwrap().to_string_lossy().into(),
            label: label.into(),
            at: now(),
        });
        self.d.head = self.d.history.len() - 1;
    }
    pub fn idle(&self) -> Result<()> {
        ensure!(
            self.d.task.is_none(),
            "End the active brief before changing the project"
        );
        Ok(())
    }
    pub fn edit(
        &mut self,
        commands: &[Value],
        label: &str,
        action: Option<&editor::Action>,
        before: Option<&Value>,
    ) -> Result<Value> {
        self.edit_with_evidence(commands, label, action, before, Value::Null)
    }

    pub fn edit_with_evidence(
        &mut self,
        commands: &[Value],
        label: &str,
        action: Option<&editor::Action>,
        before: Option<&Value>,
        evidence: Value,
    ) -> Result<Value> {
        self.edit_checked(commands, label, action, before, evidence, None)
    }

    /// Apply an edit in a new revision and record it only after the readback and `check` (which
    /// sees the edited project file and its readback) pass. Otherwise the new file is removed and
    /// the previous revision stays current.
    pub fn edit_checked(
        &mut self,
        commands: &[Value],
        label: &str,
        action: Option<&editor::Action>,
        before: Option<&Value>,
        evidence: Value,
        check: Option<&dyn Fn(&Path, &Value) -> Result<Value>>,
    ) -> Result<Value> {
        let p = self.fresh();
        // Transcripts, mixer and bin changes are real edits that the timeline summary cannot show.
        let quiet = matches!(action, Some(editor::Action::Native { commands }) if crate::native::invisible(commands));
        let work = || -> Result<(Value, Vec<Value>, Value)> {
            let reports = if let Some(live) = crate::live::active() {
                if let (
                    Some(
                        a
                        @ (editor::Action::Cutaway { .. } | editor::Action::ReplacePicture { .. }),
                    ),
                    Some(original),
                ) = (action, before)
                {
                    let scratch = tempfile::tempdir_in(&self.dir)?;
                    let checked = scratch.path().join("preflight.fcproj");
                    editor::batch(Some(&self.current()), &checked, commands)?;
                    editor::verify(a, original, &editor::inspect(&checked)?)?;
                }
                live.edit(&self.current(), &p, commands)?
            } else {
                editor::batch(Some(&self.current()), &p, commands)?
            };
            let state = editor::inspect(&p)?;
            ensure!(
                quiet || before != Some(&state),
                "Edit produced no observable change"
            );
            if let (Some(a), Some(old)) = (action, before) {
                editor::verify(a, old, &state)?;
            }
            let seen = match check {
                Some(check) => check(&p, &state)?,
                None => Value::Null,
            };
            Ok((state, reports, seen))
        };
        let (state, reports, seen) = match work() {
            Ok(s) => s,
            Err(e) => {
                let _ = fs::remove_file(p);
                return Err(e);
            }
        };
        let previous_task = self.d.task.clone();
        let previous_head = self.d.head;
        if let (Some(a), Some(t)) = (action, self.d.task.as_mut()) {
            let old: std::collections::HashMap<_, _> = before
                .and_then(|v| v["clips"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|c| Some((c["id"].as_u64()?, c)))
                .collect();
            let affected: Vec<_> = state["clips"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c["id"].as_u64().and_then(|id| old.get(&id).copied()) != Some(*c))
                .map(occurrence)
                .collect();
            let mut step = json!({"stage":t.stage,"action":a,"summary":label,"revision":self.d.history.len(),"affected":affected,"sourceEvidence":evidence});
            if matches!(a, editor::Action::Native { .. }) {
                step["result"] = json!(crate::native::brief(&reports, 900));
            }
            if let Some(binding) = t.bindings.get(t.stage).filter(|b| !b.is_null()) {
                step["binding"] = binding.clone();
            }
            if !seen.is_null() {
                step["renderedCheck"] = seen.clone();
            }
            t.steps.push(step);

            t.feedback.clear();
            t.stage += 1;
            t.offset = 0;
            t.notes.clear();
            t.views.clear();
            t.probes = 0;
            t.reviewing = t.stage == t.plan.len();
        }
        self.record(&p, label);
        if let Err(error) = self.save() {
            self.d.task = previous_task;
            self.d.head = previous_head;
            self.d.history.pop();
            let _ = fs::remove_file(p);
            return Err(error);
        }
        Ok(state)
    }
    pub fn begin(&mut self, brief: &str) -> Result<()> {
        self.begin_focused(brief, Value::Null)
    }
    pub fn begin_focused(&mut self, brief: &str, focus: Value) -> Result<()> {
        self.idle()?;
        ensure!(!brief.trim().is_empty(), "Enter an editing brief");
        self.d.task = Some(Task {
            brief: brief.into(),
            focus,
            directions: vec![],
            edit_scope: None,
            plan: vec![],
            operations: vec![],
            shots: vec![],
            shot_evidence: vec![],
            bindings: vec![],
            attempts: vec![],
            question: Value::Null,
            stage: 0,
            steps: vec![],
            feedback: String::new(),
            offset: 0,
            started: now(),
            reviewing: false,
            reviews: vec![],
            repair_passes: 0,
            notes: vec![],
            views: vec![],
            probes: 0,
        });
        self.d.draft.clear();
        self.save()
    }
    /// Add the user's direction to the active brief. The pending plan, and any shot choices
    /// bound for it, are dropped: they are planned and checked again from the new direction.
    pub fn direct(&mut self, note: &str, focus: Value) -> Result<()> {
        let t = self.d.task.as_mut().context("No active brief")?;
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
        t.bindings.truncate(t.stage);
        t.question = Value::Null;
        t.reviewing = false;
        t.repair_passes = 0;
        t.offset = 0;
        t.feedback.clear();
        self.d.draft.clear();
        self.save()
    }
    pub fn finish(&mut self, reason: &str) -> Result<()> {
        if let Some(t) = self.d.task.take() {
            self.d
                .archive
                .push(json!({"task":t,"result":reason,"at":now()}));
        }
        self.save()
    }
    pub fn restore(&mut self, index: usize) -> Result<()> {
        self.idle()?;
        ensure!(index < self.d.history.len(), "Unknown revision");
        ensure!(
            self.dir.join(&self.d.history[index].file).is_file(),
            "Revision is missing"
        );
        self.d.head = index;
        self.save()
    }
    pub fn status(&self) -> Result<Value> {
        Ok(
            json!({"name":self.d.name,"editor":"filmcraft","draft":self.d.draft,"bindingProblems":self.binding_problems(),"history":self.d.history,"head":self.d.head,"task":self.d.task,"archive":self.d.archive.iter().rev().take(8).collect::<Vec<_>>(),"file":self.current(),"timeline":editor::inspect(&self.current())?,
            "connection":{"alive":true},"exports":self.recent_exports()}),
        )
    }
    /// Saved shot choices that would be refused if applied now, checked whenever the project opens.
    pub fn binding_problems(&self) -> Vec<Value> {
        let Some(t) = &self.d.task else { return vec![] };
        let pending: Vec<_> = t.bindings.iter().enumerate().skip(t.stage).filter(|(_, b)| !b.is_null()).collect();
        if pending.is_empty() {
            return vec![];
        }
        let Ok(view) = editor::inspect(&self.current()) else { return vec![] };
        pending
            .into_iter()
            .filter_map(|(i, b)| crate::shots::revalidate(self, &view, b).err().map(|e| json!({"step":i,"problem":format!("{e:#}")})))
            .collect()
    }
    pub fn recent_exports(&self) -> Vec<&Value> {
        self.d.exports.iter().rev().take(12).collect()
    }
    /// What can be shown of a FilmCraft project while FilmCraft itself is not installed.
    pub fn offline_status(&self, guidance: &str) -> Value {
        json!({"name":self.d.name,"editor":"filmcraft","draft":self.d.draft,"history":self.d.history,"head":self.d.head,"task":self.d.task,
            "archive":self.d.archive.iter().rev().take(8).collect::<Vec<_>>(),"file":self.current(),
            "timeline":{"duration":0.0,"media":[],"clips":[],"markers":[],"captions":[],"audioMixer":[],"transitions":[],"settings":{"width":0,"height":0,"frame_rate":{"num":24,"den":1}}},
            "connection":{"alive":false,"guidance":guidance},"exports":self.recent_exports()})
    }
    pub fn save_as(&self, dir: &Path, draft: &str) -> Result<()> {
        ensure!(
            !self.d.is_resolve(),
            "This timeline lives in DaVinci Resolve. Duplicate the project in Resolve's Project Manager, then create a Rillframe project for the copy."
        );
        ensure!(
            dir.is_absolute() && !dir.exists(),
            "Choose a new project folder name"
        );
        let staging = tempfile::tempdir_in(dir.parent().context("Missing destination folder")?)?;
        for revision in &self.d.history {
            editor::save_copy(
                &self.dir.join(&revision.file),
                &staging.path().join(&revision.file),
            )?;
        }
        let cache = self.dir.join("footage-index");
        if cache.is_dir() {
            let target = staging.path().join("footage-index");
            fs::create_dir(&target)?;
            for entry in fs::read_dir(cache)? {
                let entry = entry?;
                if entry.file_type()?.is_file()
                    && entry.path().extension().is_some_and(|e| e == "json")
                {
                    fs::copy(entry.path(), target.join(entry.file_name()))?;
                }
            }
        }
        let mut manifest = json!(&self.d);
        manifest["draft"] = json!(draft);
        fs::write(
            staging.path().join("session.json"),
            serde_json::to_vec(&manifest)?,
        )?;
        fs::rename(staging.path(), dir)?;
        Ok(())
    }
    pub fn output(&self, extension: &str) -> Result<PathBuf> {
        let dir = self.dir.join("outputs");
        fs::create_dir_all(&dir)?;
        Ok(dir.join(format!(
            "cut-{:03}-{}.{}",
            self.d.head + 1,
            &uid()[..10],
            extension
        )))
    }
    pub fn adopt(&mut self, p: &Path) -> Result<()> {
        self.idle()?;
        if !p.is_file() {
            bail!("Project file is missing")
        }
        let next = self.fresh();
        editor::save_copy(p, &next)?;
        editor::inspect(&next)?;
        self.record(&next, "Imported edited FilmCraft project");
        self.save()
    }
}

pub fn occurrence(c: &Value) -> Value {
    json!({"clip":c["id"],"item":c["item"],"track":c["track"],"name":c["name"],"start":c["start"],"end":c["end"],"sourceIn":c["sourceIn"],"sourceOut":c["sourceOut"],"speed":c["speed"],"reverse":c["reverse"]})
}

pub fn capture_focus(s: &Session, input: &Value) -> Result<Value> {
    if input.is_null() {
        return Ok(Value::Null);
    }
    ensure!(
        input["revision"] == s.d.head,
        "The timeline changed. Refresh before directing this cut."
    );
    let view = editor::inspect(&s.current())?;
    let at = input["at"].as_f64().context("Missing playhead")?;
    ensure!(
        (0. ..=view["duration"].as_f64().unwrap_or(0.) + 1e-6).contains(&at),
        "Playhead outside sequence"
    );
    let clips = view["clips"].as_array().context("Missing timeline")?;
    let selected = if let Some(id) = input["clip"].as_u64() {
        Some(occurrence(
            clips
                .iter()
                .find(|c| c["id"] == id)
                .context("Selection is no longer in this revision")?,
        ))
    } else {
        None
    };
    let under: Vec<_> = clips
        .iter()
        .filter(|c| c["start"].as_f64().unwrap_or(0.) <= at && at < c["end"].as_f64().unwrap_or(0.))
        .map(occurrence)
        .collect();
    Ok(json!({"revision":s.d.head,"at":at,"selected":selected,"atPlayhead":under}))
}

pub fn focus_context(focus: &Value, view: &Value) -> Value {
    if focus.is_null() {
        return Value::Null;
    }
    let at = focus["at"].as_f64().unwrap_or(0.);
    let resolve = |old: &Value| {
        let current = view["clips"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["id"] == old["clip"] && c["item"] == old["item"]);
        let f = |v: &Value, k: &str| v[k].as_f64().unwrap_or(0.);
        let mut mapped = None;
        if let Some(c) = current {
            if f(old, "start") <= at && at < f(old, "end") && f(c, "speed") > 0. {
                let delta = (at - f(old, "start")) * f(old, "speed");
                let src = if old["reverse"] == true {
                    f(old, "sourceOut") - delta
                } else {
                    f(old, "sourceIn") + delta
                };
                let offset = if c["reverse"] == true {
                    f(c, "sourceOut") - src
                } else {
                    src - f(c, "sourceIn")
                };
                let now = f(c, "start") + offset / f(c, "speed");
                if now >= f(c, "start") && now < f(c, "end") {
                    mapped = Some(now);
                }
            }
        }
        json!({"original":old,"current":current.map(occurrence),"currentTimeOfOriginalFrame":mapped})
    };
    json!({"revision":focus["revision"],"originalPlayhead":at,"selected":focus.get("selected").filter(|v|!v.is_null()).map(resolve),
        "atPlayhead":focus["atPlayhead"].as_array().into_iter().flatten().map(resolve).collect::<Vec<_>>()})
}
