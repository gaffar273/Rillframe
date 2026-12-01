use crate::{
    editor,
    project::{uid, Session},
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
    process::Stdio,
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
pub struct Connection {
    port: u16,
    token: String,
    path: PathBuf,
    pid: u32,
}
static ACTIVE: OnceLock<Connection> = OnceLock::new();
pub fn configure(v: &Value) -> Result<()> {
    if v.is_null() {
        return Ok(());
    }
    let c: Connection = serde_json::from_value(v.clone())?;
    ensure!(
        c.port != 0 && c.token.len() == 64 && c.token.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid FilmCraft connection"
    );
    ACTIVE
        .set(c)
        .map_err(|_| anyhow::anyhow!("Already connected"))
}
pub fn active() -> Option<&'static Connection> {
    ACTIVE.get()
}
impl Connection {
    fn call(&self, args: &[&str], input: Option<&str>) -> Result<String> {
        let exe = editor::locate("filmcraft-cli").context("FilmCraft CLI missing")?;
        let mut child = editor::hidden(&exe)
            .env("FILMCRAFT_CONTROL_TOKEN", &self.token)
            .args(["--compact", "--bridge", &format!("127.0.0.1:{}", self.port)])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(mut pipe) = child.stdin.take() {
            if let Some(lines) = input {
                pipe.write_all(lines.as_bytes())?;
            }
        }
        let result = child.wait_with_output()?;
        if !result.status.success() {
            bail!(
                "FilmCraft live connection: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            )
        }
        Ok(String::from_utf8(result.stdout)?.trim().into())
    }
    fn check_document(&self) -> Result<Value> {
        let p: Value = serde_json::from_str(&self.call(&["inspect", "project"], None)?)?;
        let actual = p["path"]
            .as_str()
            .context("The FilmCraft window has no active project")?;
        ensure!(std::fs::canonicalize(actual)?==std::fs::canonicalize(&self.path)?,
            "The active FilmCraft project changed. Select the linked working copy or disconnect Live.");
        Ok(p)
    }
    pub fn capture(&self, out: &Path) -> Result<()> {
        self.check_document()?;
        let param = json!({"path":out}).to_string();
        self.call(&["exec", "file.saveCopy", &param], None)?;
        ensure!(out.is_file(), "FilmCraft did not save its live state");
        Ok(())
    }
    pub fn edit(&self, original: &Path, out: &Path, commands: &[Value]) -> Result<Vec<Value>> {
        self.check_document()?;
        let scratch = tempfile::tempdir()?;
        let checkpoint = scratch.path().join("live.fcproj");
        self.capture(&checkpoint)?;
        ensure!(
            editor::inspect(&checkpoint)? == editor::inspect(original)?,
            "The FilmCraft window contains manual changes. Capture live edits before continuing."
        );
        let mut lines = commands
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        lines.push('\n');
        let reports = editor::reports(&self.call(&["run", "-"], Some(&lines))?);
        self.capture(out)?;
        Ok(reports)
    }
    pub fn save(&self) -> Result<()> {
        self.check_document()?;
        self.call(&["exec", "file.save"], None)?;
        Ok(())
    }
}
pub fn start(s: &Session) -> Result<Value> {
    let path = s.output("fcproj")?;
    editor::save_copy(&s.current(), &path)?;
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let token = format!("{}{}", uid(), uid());
    let data = s.dir.join("filmcraft-live");
    std::fs::create_dir_all(&data)?;
    let exe = editor::locate("filmcraft").context("FilmCraft not found")?;
    let mut child = std::process::Command::new(exe)
        .env("FILMCRAFT_CONTROL_TOKEN", &token)
        .arg("--control")
        .arg(port.to_string())
        .arg("--no-recover")
        .arg("--data-dir")
        .arg(data)
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let conn = Connection {
        port,
        token,
        path,
        pid: child.id(),
    };
    let started = Instant::now();
    loop {
        let issue = match conn.check_document() {
            Ok(_) => return Ok(serde_json::to_value(conn)?),
            Err(e) => e,
        };
        ensure!(
            child.try_wait()?.is_none(),
            "FilmCraft closed during startup"
        );
        if started.elapsed() > Duration::from_secs(45) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("FilmCraft live connection did not become ready: {issue:#}")
        }
        thread::sleep(Duration::from_millis(250));
    }
}
