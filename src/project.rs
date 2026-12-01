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
    pub label: String,
    pub at: u64,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Task {
    pub brief: String,
    pub plan: Vec<String>,
    #[serde(default)]
    pub operations: Vec<String>,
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
    f.try_lock_exclusive()
        .context("Session is busy in another window")?;
    Ok(f)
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
    pub fn open(dir: &Path) -> Result<Self> {
        let guard = lock(dir)?;
        let d: Document = serde_json::from_reader(File::open(dir.join("session.json"))?)?;
        ensure!(
            d.version == 1 && d.head < d.history.len(),
            "Invalid session manifest"
        );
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
    fn record(&mut self, p: &Path, label: &str) {
        self.d.history.push(Revision {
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
        let p = self.fresh();
        // Transcripts, mixer and bin changes are real edits that the timeline summary cannot show.
        let quiet = matches!(action, Some(editor::Action::Native { commands }) if crate::native::invisible(commands));
        let work = || -> Result<(Value, Vec<Value>)> {
            let reports = if let Some(live) = crate::live::active() {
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
            Ok((state, reports))
        };
        let (state, reports) = match work() {
            Ok(s) => s,
            Err(e) => {
                let _ = fs::remove_file(p);
                return Err(e);
            }
        };
        let previous_task = self.d.task.clone();
        let previous_head = self.d.head;
        if let (Some(a), Some(t)) = (action, self.d.task.as_mut()) {
            let mut step = json!({"stage":t.stage,"action":a,"summary":label});
            if matches!(a, editor::Action::Native { .. }) {
                step["result"] = json!(crate::native::brief(&reports, 900));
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
        self.idle()?;
        ensure!(!brief.trim().is_empty(), "Enter an editing brief");
        self.d.task = Some(Task {
            brief: brief.into(),
            plan: vec![],
            operations: vec![],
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
            json!({"name":self.d.name,"draft":self.d.draft,"history":self.d.history,"head":self.d.head,"task":self.d.task,"archive":self.d.archive.iter().rev().take(8).collect::<Vec<_>>(),"file":self.current(),"timeline":editor::inspect(&self.current())?}),
        )
    }
    pub fn save_as(&self, dir: &Path, draft: &str) -> Result<()> {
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
