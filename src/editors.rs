//! Which editors this computer has, and what each can do here. Rillframe's own project
//! management needs neither of them.
use crate::{editor, resolve};
use serde_json::{json, Value};
use std::fs;

fn filmcraft() -> Value {
    let cli = editor::locate("filmcraft-cli");
    let app = editor::locate("filmcraft");
    let mut out = json!({"installed":cli.is_some(),"cli":cli,"path":app,"version":Value::Null,"formats":[],"limits":[]});
    if cli.is_none() {
        out["limits"] = json!(["FilmCraft was not found. Install it, or set FILMCRAFT_PATH and FILMCRAFT_CLI_PATH, to edit and export FilmCraft projects."]);
        return out;
    }
    if let Ok(text) = editor::cli(None, None, &["--version"], None) {
        out["version"] = json!(text.rsplit(' ').next().unwrap_or(&text));
    }
    let mut limits = vec![];
    if app.is_none() {
        limits.push("The FilmCraft desktop window was not found, so the live window is unavailable; editing and export still work.".to_owned());
    }
    if let Ok(formats) = editor::cli(None, None, &["exec", "export.formats"], None)
        .and_then(|t| Ok(serde_json::from_str::<Vec<Value>>(&t)?))
    {
        let missing: Vec<&str> = formats.iter().filter(|f| f["available"] == false && f["video"] == true).filter_map(|f| f["label"].as_str()).collect();
        if !missing.is_empty() {
            limits.push(format!("This FilmCraft installation cannot encode {}.", missing.join(", ")));
        }
        out["formats"] = json!(formats.iter().filter(|f| f["available"] == true).map(|f| f["id"].clone()).collect::<Vec<_>>());
    }
    out["limits"] = json!(limits);
    out
}

fn resolve_info() -> Value {
    let path = editor::locate("Resolve");
    let connected = resolve::alive();
    let beat: Value = fs::read_to_string(resolve::dir().join("bridge.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut out = json!({"installed":path.is_some(),"path":path,"connected":connected,"bridge":beat["version"],"product":Value::Null,"version":Value::Null,"edition":Value::Null,"limits":[]});
    let mut limits = vec![];
    if connected && resolve::bridge_version() >= 2 {
        if let Ok(info) = resolve::one(json!({"op":"capabilities"})) {
            for key in ["product", "version", "edition", "formats", "render", "still", "timelineExport"] {
                out[key] = info[key].clone();
            }
            if info["render"] != true {
                limits.push("This Resolve does not accept render-queue scripting; Rillframe guides you through the Deliver page instead.".to_owned());
            }
        }
    } else if path.is_some() {
        limits.push("Version and edition are read once the bridge is running: in Resolve choose Workspace → Scripts → Rillframe Bridge.".to_owned());
    } else {
        limits.push("DaVinci Resolve was not found. Install it, or set RESOLVE_PATH, to edit and export Resolve projects.".to_owned());
    }
    let free = out["edition"] != "studio";
    if cfg!(target_os = "linux") && free {
        limits.push("The free version of Resolve for Linux cannot read or write H.264, HEVC or AAC. Use DNxHR or ProRes sources with PCM audio and a mastering export, or Resolve Studio.".to_owned());
    }
    if free {
        limits.push("The free version only runs scripts from its own menu, so the bridge must be started from Workspace → Scripts. Resolve Studio can also be reached from outside.".to_owned());
    }
    out["limits"] = json!(limits);
    out
}

pub fn detect() -> Value {
    json!({"platform":std::env::consts::OS,"filmcraft":filmcraft(),"resolve":resolve_info()})
}
