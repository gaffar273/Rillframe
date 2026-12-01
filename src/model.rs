use crate::{editor, project::uid};
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{Read, Seek, SeekFrom},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    thread,
    time::Duration,
};

#[derive(Default, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    pub mode: String,
    pub server: String,
    pub gguf: String,
    pub base: String,
    pub model: String,
    pub key: String,
    pub vision: bool,
    pub subtitles: bool,
}
fn scan(p: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    if let Ok(entries) = fs::read_dir(p) {
        for e in entries.flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.ends_with(".gguf")
                && !n.starts_with("mmproj")
                && !n.starts_with("mtp-")
                && (!n.contains("-of-") || n.contains("-00001-of-"))
            {
                out.push(p);
            } else if !matches!(n.as_str(), "blobs" | ".locks" | ".git")
                && e.file_type().is_ok_and(|t| t.is_dir())
            {
                scan(&p, depth - 1, out);
            }
        }
    }
}
pub fn defaults() -> Value {
    let home = PathBuf::from(
        env::var_os("USERPROFILE")
            .or_else(|| env::var_os("HOME"))
            .unwrap_or_default(),
    );
    let hf = env::var_os("HF_HUB_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            env::var_os("HF_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".cache/huggingface"))
                .join("hub")
        });
    let mut ggufs = vec![];
    scan(&hf, 6, &mut ggufs);
    scan(&home.join(".lmstudio/models"), 6, &mut ggufs);
    ggufs.sort_by_key(|p| {
        (
            !p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
                .starts_with("gemma-4-e4b-it-q4_0"),
            p.to_owned(),
        )
    });
    json!({"server":editor::locate("llama-server"),"ggufs":ggufs,"filmcraft":editor::locate("filmcraft"),"resolve":editor::locate("Resolve")})
}
struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub struct Model {
    base: String,
    key: String,
    id: String,
    local: bool,
    http: ureq::Agent,
    _guard: Option<ChildGuard>,
}
impl Model {
    pub fn connect(c: Config, dir: &Path) -> Result<Self> {
        let http = ureq::AgentBuilder::new()
            .tls_connector(std::sync::Arc::new(native_tls::TlsConnector::new()?))
            .timeout(Duration::from_secs(240))
            .redirects(0)
            .build();
        if c.mode == "api" {
            ensure!(
                c.base.starts_with("http://") || c.base.starts_with("https://"),
                "Use an HTTP(S) API base URL"
            );
            ensure!(!c.model.trim().is_empty(), "Enter the served model name");
            return Ok(Self {
                base: c.base.trim_end_matches('/').into(),
                key: c.key,
                id: c.model,
                local: false,
                http,
                _guard: None,
            });
        }
        ensure!(
            Path::new(&c.server).is_file() && Path::new(&c.gguf).is_file(),
            "Choose llama-server and a GGUF model in Model settings"
        );
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let key = uid();
        let mut log = tempfile::tempfile()?;
        let mut server = editor::hidden(Path::new(&c.server));
        if c.vision {
            let dir = Path::new(&c.gguf).parent().context("Invalid model path")?;
            let projectors: Vec<_> = fs::read_dir(dir)?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let name = p
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase();
                    name.contains("mmproj") && name.ends_with(".gguf") && p.is_file()
                })
                .collect();
            ensure!(
                projectors.len() == 1,
                "Reading source frames requires one matching mmproj GGUF beside the local model"
            );
            server.arg("--mmproj").arg(&projectors[0]);
        }
        let child = server
            .arg("-m")
            .arg(&c.gguf)
            .args([
                "--alias",
                "edit-model",
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "-c",
                "8192",
                "--parallel",
                "1",
                "--api-key",
                &key,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log.try_clone()?))
            .spawn()?;
        let mut guard = ChildGuard(child);
        let base = format!("http://127.0.0.1:{port}/v1");
        for _ in 0..600 {
            ensure!(
                !dir.join("pause.request").exists(),
                "Paused while loading the model"
            );
            if guard.0.try_wait()?.is_some() {
                let size = log.metadata()?.len();
                log.seek(SeekFrom::Start(size.saturating_sub(2400)))?;
                let mut buf = vec![];
                log.read_to_end(&mut buf)?;
                bail!(
                    "Model load failed: {}",
                    String::from_utf8_lossy(&buf).replace(&key, "***")
                );
            }
            if http
                .get(&format!("{base}/models"))
                .timeout(Duration::from_secs(2))
                .set("Authorization", &format!("Bearer {key}"))
                .call()
                .is_ok()
            {
                return Ok(Self {
                    base,
                    key,
                    id: "edit-model".into(),
                    local: true,
                    http,
                    _guard: Some(guard),
                });
            }
            thread::sleep(Duration::from_millis(500));
        }
        bail!("Model load timed out")
    }
    pub fn ask(&self, system: &str, context: &Value, schema: Value) -> Result<Value> {
        self.request(system, json!(context.to_string()), schema)
    }

    pub fn describe_frames(&self, frames: &[(f64, Vec<u8>)]) -> Result<String> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let mut parts = vec![
            json!({"type":"text","text":"Briefly describe the visible subjects, legible words, framing, and action. Attribute changing details to their actual sample times. Only report visible details. Return JSON with a description string."}),
        ];
        for (seconds, frame) in frames {
            parts.push(
                json!({"type":"text","text":format!("Source frame at {seconds:.3} seconds")}),
            );
            parts.push(json!({"type":"image_url","image_url":{"url":format!("data:image/png;base64,{}",STANDARD.encode(frame))}}));
        }
        let schema = json!({"type":"object","properties":{"description":{"type":"string"}},"required":["description"],"additionalProperties":false});
        let answer = self.request(
            "You log source footage for an editor.",
            json!(parts),
            schema,
        )?;
        let description = answer["description"].as_str().unwrap_or("").trim();
        ensure!(
            !description.is_empty(),
            "Model returned an empty shot description"
        );
        Ok(description.chars().take(480).collect())
    }

    fn request(&self, system: &str, content: Value, schema: Value) -> Result<Value> {
        let mut b = json!({"model":self.id,"temperature":0.1,"max_tokens":1200,"messages":[{"role":"system","content":system},{"role":"user","content":content}]});
        if self.local {
            b["response_format"] =
                json!({"type":"json_schema","json_schema":{"name":"edit_reply","schema":schema}});
            b["chat_template_kwargs"] = json!({"enable_thinking":false});
        }
        let mut req = self.http.post(&format!("{}/chat/completions", self.base));
        if !self.key.is_empty() {
            req = req.set("Authorization", &format!("Bearer {}", self.key));
        }
        let res = req.send_json(b).map_err(|e| match e {
            ureq::Error::Status(n, r) => anyhow!(
                "Model HTTP {n}: {}",
                r.into_string()
                    .unwrap_or_default()
                    .chars()
                    .take(1200)
                    .collect::<String>()
            ),
            other => anyhow!("Model connection: {other}"),
        })?;
        let v: Value = res.into_json()?;
        let msg = v
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .context("Model returned no reply text")?;
        let txt = msg
            .trim()
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        serde_json::from_str(txt).context("Model returned invalid JSON")
    }
}
