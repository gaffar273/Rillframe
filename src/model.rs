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
    /// The model accepts images, so the agent may show it frames of the footage and the cut.
    pub vision: bool,
    #[serde(rename = "analyzeFootage")]
    pub analyze_footage: bool,
    pub subtitles: bool,
    /// Vision projector for a local GGUF model.
    pub mmproj: String,
    /// Context window for local inference, in tokens.
    pub context: u32,
    /// For mode "cli": which signed-in assistant to use (claude, codex or gemini).
    pub provider: String,
    /// For mode "cli": the assistant's executable, when it is not found automatically.
    pub command: String,
}
/// Command-line assistants that answer with the subscription the user is signed in to.
pub const ASSISTANTS: &[&str] = &["claude", "codex", "gemini"];
fn on_path(name: &str) -> Option<PathBuf> {
    let dirs = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&dirs)
        .flat_map(|d| {
            [".exe", ".cmd", ".bat", ""]
                .iter()
                .map(move |ext| d.join(format!("{name}{ext}")))
        })
        .find(|p| p.is_file())
}
/// The Claude desktop app ships its own command-line build; use the newest one it has.
fn bundled_claude() -> Option<PathBuf> {
    let home = PathBuf::from(env::var_os("USERPROFILE").or_else(|| env::var_os("HOME"))?);
    let roots = [
        env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Claude")),
        Some(home.join(".config/Claude")),
        Some(home.join("Library/Application Support/Claude")),
    ];
    let mut found = vec![];
    for root in roots.into_iter().flatten() {
        for version in fs::read_dir(root.join("claude-code")).into_iter().flatten().flatten() {
            for build in fs::read_dir(version.path()).into_iter().flatten().flatten() {
                let exe = build
                    .path()
                    .join(format!("claude{}", env::consts::EXE_SUFFIX));
                if exe.is_file() {
                    let rank: Vec<u64> = version
                        .file_name()
                        .to_string_lossy()
                        .split('.')
                        .filter_map(|n| n.parse().ok())
                        .collect();
                    found.push((rank, exe));
                }
            }
        }
    }
    found.sort();
    found.pop().map(|(_, exe)| exe)
}
pub fn assistant(provider: &str) -> Option<PathBuf> {
    on_path(provider).or_else(|| (provider == "claude").then(bundled_claude).flatten())
}
struct Cli {
    exe: PathBuf,
    provider: String,
    model: String,
}
impl Cli {
    fn ask(&self, system: &str, context: &Value) -> Result<String> {
        let work = tempfile::tempdir()?;
        let request = format!(
            "{context}\n\nReply with only the JSON object described in your instructions. Do not use tools."
        );
        let mut c = editor::hidden(&self.exe);
        let input = match self.provider.as_str() {
            "claude" => {
                let rules = work.path().join("instructions.txt");
                fs::write(&rules, system)?;
                c.args(["-p", "--output-format", "text", "--system-prompt-file"])
                    .arg(&rules)
                    .args([
                        "--tools",
                        "",
                        "--strict-mcp-config",
                        "--no-session-persistence",
                        "--disable-slash-commands",
                    ]);
                if !self.model.is_empty() {
                    c.args(["--model", &self.model]);
                }
                request
            }
            "codex" => {
                c.args(["exec", "--skip-git-repo-check", "--sandbox", "read-only"]);
                if !self.model.is_empty() {
                    c.args(["--model", &self.model]);
                }
                c.arg("-");
                format!("{system}\n\n{request}")
            }
            _ => {
                if !self.model.is_empty() {
                    c.args(["-m", &self.model]);
                }
                c.args(["-p", "Follow the instructions given on standard input."]);
                format!("{system}\n\n{request}")
            }
        };
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        let mut child = c
            .current_dir(work.path())
            .stdin(Stdio::piped())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()
            .with_context(|| format!("Could not start {}", self.exe.display()))?;
        if let Some(mut pipe) = child.stdin.take() {
            use std::io::Write;
            // A tool that exits at once (signed out, say) closes its input early; its own
            // message is the useful error, not the broken pipe.
            let _ = pipe.write_all(input.as_bytes());
        }
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if started.elapsed() > Duration::from_secs(300) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("The {} assistant did not answer in time", self.provider);
            }
            thread::sleep(Duration::from_millis(50));
        };
        let read = |f: &mut fs::File| -> Result<String> {
            f.seek(SeekFrom::Start(0))?;
            let mut text = String::new();
            f.read_to_string(&mut text)?;
            Ok(text)
        };
        let (answer, errors) = (read(&mut stdout)?, read(&mut stderr)?);
        ensure!(
            status.success() && !answer.trim().is_empty(),
            "The {} assistant failed. Check that it is signed in. {}",
            self.provider,
            format!("{} {}", errors.trim(), answer.trim())
                .chars()
                .take(600)
                .collect::<String>()
        );
        Ok(answer)
    }
}
fn parse(msg: &str) -> Result<Value> {
    // Models without schema support often wrap the object in prose or a code fence.
    let txt = match (msg.find('{'), msg.rfind('}')) {
        (Some(a), Some(b)) if a < b => &msg[a..=b],
        _ => msg.trim(),
    };
    serde_json::from_str(txt).context("Model returned invalid JSON")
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
    let assistants: serde_json::Map<String, Value> = ASSISTANTS
        .iter()
        .map(|name| (name.to_string(), json!(assistant(name))))
        .collect();
    json!({"assistants":assistants,"server":editor::locate("llama-server"),"ggufs":ggufs,"filmcraft":editor::locate("filmcraft"),"resolve":editor::locate("Resolve")})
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
    pub vision: bool,
    structured: std::cell::Cell<bool>,
    cli: Option<Cli>,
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
        if c.mode == "cli" {
            ensure!(
                ASSISTANTS.contains(&c.provider.as_str()),
                "Choose claude, codex or gemini as the signed-in assistant"
            );
            let exe = if c.command.is_empty() {
                assistant(&c.provider).with_context(|| {
                    format!(
                        "The {} command-line assistant is not installed or not on PATH",
                        c.provider
                    )
                })?
            } else {
                PathBuf::from(&c.command)
            };
            ensure!(exe.is_file(), "The assistant executable is missing");
            return Ok(Self {
                base: String::new(),
                key: String::new(),
                id: c.model.clone(),
                local: false,
                vision: false,
                structured: std::cell::Cell::new(false),
                cli: Some(Cli {
                    exe,
                    provider: c.provider,
                    model: c.model,
                }),
                http,
                _guard: None,
            });
        }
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
                vision: c.vision || c.analyze_footage,
                structured: std::cell::Cell::new(true),
                cli: None,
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
        let projector = if !c.mmproj.is_empty() {
            let p = PathBuf::from(&c.mmproj);
            ensure!(p.is_file(), "The vision projector file is missing");
            Some(p)
        } else if c.vision || c.analyze_footage {
            let dir = Path::new(&c.gguf).parent().context("Invalid model path")?;
            let projectors: Vec<_> = fs::read_dir(dir)?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                    name.contains("mmproj") && name.ends_with(".gguf") && p.is_file()
                })
                .collect();
            ensure!(
                projectors.len() == 1,
                "Reading source frames requires one matching mmproj GGUF beside the local model"
            );
            projectors.into_iter().next()
        } else {
            None
        };
        let context = if c.context == 0 {
            8192
        } else {
            c.context.clamp(4096, 262144)
        };
        let mut server = editor::hidden(Path::new(&c.server));
        if let Some(p) = &projector {
            server.arg("--mmproj").arg(p);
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
                &context.to_string(),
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
                    vision: projector.is_some(),
                    structured: std::cell::Cell::new(true),
                    cli: None,
                    http,
                    _guard: Some(guard),
                });
            }
            thread::sleep(Duration::from_millis(500));
        }
        bail!("Model load timed out")
    }
    /// Ask for one JSON reply. `images` are base64 PNGs shown alongside the context.
    pub fn ask(
        &self,
        system: &str,
        context: &Value,
        schema: Value,
        images: &[String],
    ) -> Result<Value> {
        if let Some(cli) = &self.cli {
            return parse(&cli.ask(system, context)?);
        }
        let user = if images.is_empty() || !self.vision {
            json!(context.to_string())
        } else {
            let mut parts = vec![json!({"type":"text","text":context.to_string()})];
            for png in images {
                parts.push(json!({"type":"image_url","image_url":{"url":format!("data:image/png;base64,{png}")}}));
            }
            json!(parts)
        };
        self.request(system, user, schema)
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

    /// Transcribe the text visible in one image. The model is told nothing about the edit, the
    /// file or what text is expected, so its answer can serve as independent evidence.
    pub fn read_text(&self, png: &[u8]) -> Result<String> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        ensure!(self.vision, "This model cannot read images");
        let parts = json!([
            {"type":"text","text":"Write out the text that is visible in this image, exactly as written, in reading order. Do not describe the image and do not guess at text you cannot read. If no text is visible, return an empty string. Return JSON with a text string."},
            {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{}",STANDARD.encode(png))}}
        ]);
        let schema = json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"],"additionalProperties":false});
        let answer = self.request("You transcribe text from images.", parts, schema)?;
        Ok(answer["text"].as_str().unwrap_or("").chars().take(400).collect())
    }

    fn request(&self, system: &str, content: Value, schema: Value) -> Result<Value> {
        let mut b = json!({"model":self.id,"temperature":0.1,"max_tokens":2000,"messages":[{"role":"system","content":system},{"role":"user","content":content}]});
        if self.local {
            b["chat_template_kwargs"] = json!({"enable_thinking":false});
        }
        let send = |body: &Value| {
            let mut req = self.http.post(&format!("{}/chat/completions", self.base));
            if !self.key.is_empty() {
                req = req.set("Authorization", &format!("Bearer {}", self.key));
            }
            req.send_json(body.clone())
        };
        let mut reply = None;
        if self.structured.get() {
            let mut strict = b.clone();
            strict["response_format"] =
                json!({"type":"json_schema","json_schema":{"name":"edit_reply","schema":schema}});
            match send(&strict) {
                // Services that do not take a schema still get the same instructions in the prompt.
                Err(ureq::Error::Status(400 | 404 | 415 | 422 | 501, _)) if !self.local => {
                    self.structured.set(false)
                }
                other => reply = Some(other),
            }
        }
        let res = reply.unwrap_or_else(|| send(&b)).map_err(|e| match e {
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
        parse(msg)
    }
}
