//! Each editor on its own, driven through the engine exactly as the desktop app drives it.
//! The Resolve tests hide FilmCraft from the engine; the FilmCraft tests run with no Resolve.
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

struct Rig {
    home: PathBuf,
    transfer: PathBuf,
    filmcraft: bool,
}
impl Rig {
    fn new(root: &Path, filmcraft: bool) -> Self {
        let rig = Rig { home: root.join("home"), transfer: root.join("transfer"), filmcraft };
        fs::create_dir_all(&rig.home).unwrap();
        fs::create_dir_all(&rig.transfer).unwrap();
        rig
    }
    /// One request to the engine binary. Without `filmcraft` the engine cannot find FilmCraft at
    /// all, so any call into it on the Resolve path fails the test.
    fn ask(&self, request: Value) -> Result<Value, String> {
        let mut c = Command::new(env!("CARGO_BIN_EXE_cutline-engine"));
        c.env("CUTLINE_RESOLVE_DIR", &self.transfer).env_remove("RESOLVE_PATH");
        if !self.filmcraft {
            c.env("HOME", &self.home).env("PATH", "/usr/bin:/bin").env_remove("FILMCRAFT_CLI_PATH").env_remove("FILMCRAFT_PATH")
                .env_remove("LOCALAPPDATA").env_remove("ProgramFiles");
        }
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(request.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let last: Value = String::from_utf8_lossy(&out.stdout).lines().rev()
            .find_map(|l| serde_json::from_str::<Value>(l).ok().filter(|v| v.get("ok").is_some()))
            .expect("engine reply");
        if last["ok"] == true { Ok(last["result"].clone()) } else { Err(last["error"].as_str().unwrap_or("").to_owned()) }
    }
    fn bridge(&self, edition: &str, render_seconds: &str) -> Child {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let child = Command::new("python3")
            .arg(root.join("tests/fake_resolve.py")).arg(root.join("resolve/Rillframe Bridge.py")).arg(&self.transfer)
            .env("FAKE_EDITION", edition).env("FAKE_RENDER_SECONDS", render_seconds)
            .env("FAKE_PROJECTS", if self.transfer.join("seen").exists() { "Golconda Fort" } else { "" })
            .stdout(Stdio::null()).spawn().unwrap();
        for _ in 0..400 {
            if self.transfer.join("bridge.json").is_file() {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        // Later stand-ins start with the project the first one was asked to create.
        fs::write(self.transfer.join("seen"), b"").unwrap();
        child
    }
    fn stop(&self, mut bridge: Child) {
        fs::remove_file(self.transfer.join("bridge.json")).unwrap();
        assert!(bridge.wait().unwrap().success());
    }
}
fn settings(dir: &Path, name: &str, codec: &str) -> Value {
    json!({"dir":dir,"name":name,"codec":codec,"audio":true,"source":"full","hardware":"off"})
}

#[test]
#[ignore = "requires python3"]
fn resolve_project_from_creation_to_export_without_filmcraft() {
    let tmp = tempfile::tempdir().unwrap();
    let rig = Rig::new(tmp.path(), false);
    let found = rig.ask(json!({"cmd":"discover"})).unwrap();
    assert_eq!(found["editors"]["filmcraft"]["installed"], false, "FilmCraft must be hidden for this test");
    assert_eq!(found["editors"]["resolve"]["installed"], false);
    let session = tmp.path().join("Fort");
    let out = tmp.path().join("renders");
    let q = |cmd: &str, extra: Value| {
        let mut v = json!({"cmd":cmd,"session":session});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        rig.ask(v)
    };

    // The project exists before Resolve is running; nothing is lost by connecting later.
    let made = q("create", json!({"name":"Golconda Fort","editor":"resolve"})).unwrap();
    assert_eq!((&made["editor"], &made["connection"]["alive"]), (&json!("resolve"), &json!(false)));
    assert!(made["connection"]["guidance"].as_str().unwrap().contains("not found"));
    let waiting = q("export", json!({"settings":settings(&out, "early", "h264")})).unwrap();
    assert_eq!(waiting["export"]["status"], "guided");

    let bridge = rig.bridge("studio", "0.4");
    let live = q("status", json!({"reopen":true})).unwrap();
    assert_eq!(live["connection"]["alive"], true, "{live}");
    assert_eq!((&live["connection"]["project"], &live["connection"]["edition"]), (&json!("Golconda Fort"), &json!("studio")));

    let clip = tmp.path().join("gate.mov");
    fs::write(&clip, b"media").unwrap();
    let added = q("add", json!({"paths":[clip]})).unwrap();
    let media = added["timeline"]["media"][0].clone();
    assert_eq!(media["name"], "gate.mov");
    let edited = q("edit", json!({"ops":[
        {"op":"new_timeline","name":"Main"},
        {"op":"place","media":media["rid"],"at":0,"source":0,"duration":6},
        {"op":"split","at":3},
        {"op":"marker","at":1,"text":"Gate"},
        {"op":"title","at":0,"text":"Golconda Fort"},
    ]})).unwrap();
    let t = &edited["timeline"];
    assert_eq!((&t["name"], &t["duration"], &t["settings"]["width"]), (&json!("Main"), &json!(6.0), &json!(1920)));
    assert_eq!(t["clips"].as_array().unwrap().iter().filter(|c| c["track"] == "V1").count(), 2);
    assert!(t["clips"].as_array().unwrap().iter().any(|c| c["generated"] == true && c["text"] == "Golconda Fort"));
    assert_eq!(t["markers"][0]["text"], "Gate");

    // Review, save and reopen all go to Resolve.
    let still = q("preview", json!({"seconds":1.5})).unwrap();
    assert!(fs::metadata(still["path"].as_str().unwrap()).unwrap().len() > 0);
    assert_eq!(q("save", json!({"draft":"Tighten the gate shot"})).unwrap()["resolveSaved"], true);
    let reopened = q("status", json!({"reopen":true})).unwrap();
    assert_eq!((&reopened["draft"], &reopened["timeline"]["name"]), (&json!("Tighten the gate shot"), &json!("Main")));
    for filmcraft_only in ["thumbnail", "playback", "checkout", "live_start", "audition"] {
        assert!(q(filmcraft_only, json!({})).unwrap_err().contains("Resolve"), "{filmcraft_only}");
    }

    // Native Deliver export with the 4K preset.
    let options = q("export_options", json!({})).unwrap();
    assert_eq!((&options["editor"], &options["guided"], &options["controls"]["hardware"]), (&json!("resolve"), &json!(false), &json!(true)));
    let preset = options["presets"].as_array().unwrap().iter().find(|p| p["id"] == "web4k").unwrap();
    assert_eq!(preset["available"], true);
    assert_eq!((&preset["settings"]["width"], &preset["settings"]["bitrateKbps"]), (&json!(3840), &json!(60000)));
    let mut web = preset["settings"].clone();
    web["dir"] = json!(out);
    web["hardware"] = json!("auto");
    web["fps"] = json!(30);
    let done = q("export", json!({"settings":web})).unwrap();
    let e = &done["export"];
    assert_eq!((&e["status"], &e["codec"], &e["container"]), (&json!("done"), &json!("H264_NVIDIA"), &json!("mp4")), "{e}");
    assert!(e["encoder"].as_str().unwrap().contains("DaVinci Resolve Studio"));
    assert!(e["fallback"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("frame rate")), "{e}");
    assert!(fs::metadata(e["path"].as_str().unwrap()).unwrap().len() > 0);

    // A render that fails in Resolve is recorded with Resolve's reason.
    let failed = q("export", json!({"settings":settings(&out, "will fail", "h264")})).unwrap();
    assert_eq!(failed["export"]["status"], "failed");
    assert!(failed["export"]["error"].as_str().unwrap().contains("Encoder initialisation failed"));
    // Proxy export cannot be scripted, so the user is walked through Deliver.
    let mut proxy = settings(&out, "proxy cut", "h264");
    proxy["source"] = json!("proxy");
    let guided = q("export", json!({"settings":proxy})).unwrap();
    assert_eq!(guided["export"]["status"], "guided");
    assert!(guided["export"]["steps"].as_array().unwrap().iter().any(|s| s.as_str().unwrap().contains("Use proxy media")));
    rig.stop(bridge);

    // Cancel a long render, close everything, reopen the saved project and retry it.
    let bridge = rig.bridge("studio", "3");
    let mut master = options["presets"].as_array().unwrap().iter().find(|p| p["id"] == "master").unwrap()["settings"].clone();
    master["dir"] = json!(out);
    assert_eq!(master["codec"], "prores");
    let cancelled = thread::scope(|scope| {
        let job = scope.spawn(|| q("export", json!({"settings":master})).unwrap());
        thread::sleep(Duration::from_millis(900));
        q("export_cancel", json!({})).unwrap();
        job.join().unwrap()
    });
    assert_eq!(cancelled["export"]["status"], "cancelled", "{cancelled}");
    assert!(!out.join("Golconda Fort.mov").exists());
    let saved = q("status", json!({"reopen":true})).unwrap();
    let again = saved["exports"].as_array().unwrap().iter().find(|e| e["status"] == "cancelled").unwrap()["id"].clone();
    let retried = q("export", json!({"retry":again})).unwrap();
    assert_eq!((&retried["export"]["status"], &retried["export"]["codec"]), (&json!("done"), &json!("ProRes422HQ")), "{retried}");
    assert_eq!(retried["export"]["retryOf"], again);
    rig.stop(bridge);

    // With the bridge gone the project still opens, shows its last timeline and its exports.
    let offline = q("status", json!({})).unwrap();
    assert_eq!(offline["connection"]["alive"], false);
    assert_eq!(offline["timeline"]["name"], "Main");
    assert!(offline["exports"].as_array().unwrap().len() >= 5);

    // Free Resolve on Linux: no H.264, so the mastering preset moves to DNxHR.
    let bridge = rig.bridge("free-linux", "0.3");
    let free = q("export_options", json!({})).unwrap();
    let h264 = free["codecs"].as_array().unwrap().iter().find(|c| c["id"] == "h264").unwrap();
    assert_eq!(h264["available"], false);
    assert!(h264["reason"].as_str().unwrap().contains("does not offer"));
    let mut dnx = free["presets"].as_array().unwrap().iter().find(|p| p["id"] == "master").unwrap()["settings"].clone();
    assert_eq!(dnx["codec"], "dnxhr");
    dnx["dir"] = json!(out);
    dnx["name"] = json!("free master");
    let mastered = q("export", json!({"settings":dnx})).unwrap();
    assert_eq!((&mastered["export"]["status"], &mastered["export"]["codec"]), (&json!("done"), &json!("DNxHR_HQX")), "{mastered}");
    let refused = q("export", json!({"settings":settings(&out, "free h264", "h264")})).unwrap();
    assert_eq!(refused["export"]["status"], "failed");
    assert!(refused["export"]["error"].as_str().unwrap().contains("cannot encode h264"), "{refused}");
    rig.stop(bridge);

    // A Resolve without render scripting: Rillframe guides the user through Deliver instead.
    let bridge = rig.bridge("no-render", "0.3");
    let limited = q("export_options", json!({})).unwrap();
    assert_eq!(limited["guided"], true);
    let by_hand = q("export", json!({"settings":settings(&out, "by hand", "h264")})).unwrap();
    assert_eq!(by_hand["export"]["status"], "guided");
    assert!(by_hand["export"]["steps"].as_array().unwrap().iter().any(|s| s.as_str().unwrap().contains("Render All")));
    rig.stop(bridge);
}

#[test]
#[ignore = "requires a FilmCraft installation"]
fn filmcraft_project_from_creation_to_export_without_resolve() {
    let tmp = tempfile::tempdir().unwrap();
    let rig = Rig::new(tmp.path(), true);
    let cli = cutline_engine::editor::locate("filmcraft-cli").unwrap();
    let probe = |p: &str| -> Value {
        serde_json::from_slice(&Command::new(&cli).args(["--compact", "probe", p]).output().unwrap().stdout).unwrap()
    };
    let out = tmp.path().join("renders");
    let q = |session: &Path, cmd: &str, extra: Value| {
        let mut v = json!({"cmd":cmd,"session":session});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        rig.ask(v)
    };
    let found = rig.ask(json!({"cmd":"discover"})).unwrap();
    assert_eq!(found["editors"]["filmcraft"]["installed"], true);
    assert_eq!(found["editors"]["resolve"]["connected"], false);

    // A source rendered by FilmCraft itself through the same export path.
    let fixture = tmp.path().join("fixture");
    q(&fixture, "create", json!({"name":"Fixture"})).unwrap();
    q(&fixture, "edit", json!({"action":{"op":"format","width":640,"height":360,"fps":24}})).unwrap();
    q(&fixture, "edit", json!({"action":{"op":"title","text":"Stone wall","at":0,"duration":4,"size":60}})).unwrap();
    let source = q(&fixture, "export", json!({"settings":settings(&tmp.path().join("media"), "wall", "h264")})).unwrap();
    assert_eq!(source["export"]["status"], "done", "{source}");
    let source = source["export"]["path"].as_str().unwrap().to_owned();

    let session = tmp.path().join("Fort");
    let made = q(&session, "create", json!({"name":"Golconda Fort"})).unwrap();
    assert_eq!((&made["editor"], &made["connection"]["alive"]), (&json!("filmcraft"), &json!(true)));
    q(&session, "edit", json!({"action":{"op":"format","width":640,"height":360,"fps":30}})).unwrap();
    let added = q(&session, "add", json!({"paths":[source]})).unwrap();
    let item = added["timeline"]["media"][0]["id"].clone();
    q(&session, "edit", json!({"action":{"op":"place","item":item,"at":0,"source":0,"duration":4}})).unwrap();
    q(&session, "edit", json!({"action":{"op":"title","text":"Golconda Fort","at":0,"duration":1.5,"size":48}})).unwrap();
    let edited = q(&session, "edit", json!({"action":{"op":"title","text":"Golconda Fort","at":2,"duration":1.5,"size":48}})).unwrap();
    assert_eq!(edited["timeline"]["duration"], 4.0);
    let frame = q(&session, "preview", json!({"seconds":0.5})).unwrap();
    assert!(fs::metadata(frame["path"].as_str().unwrap()).unwrap().len() > 0);
    q(&session, "save", json!({"draft":"Hold on the gate"})).unwrap();
    let reopened = q(&session, "status", json!({"reopen":true})).unwrap();
    assert_eq!((&reopened["draft"], &reopened["editor"]), (&json!("Hold on the gate"), &json!("filmcraft")));

    // Export with every control: size, rate, bitrate, range, audio.
    let options = q(&session, "export_options", json!({})).unwrap();
    assert_eq!((&options["editor"], &options["controls"]["proxy"]["available"]), (&json!("filmcraft"), &json!(false)));
    let web = options["presets"].as_array().unwrap().iter().find(|p| p["id"] == "web4k").unwrap();
    assert_eq!((&web["settings"]["width"], &web["settings"]["height"], &web["settings"]["bitrateKbps"]), (&json!(3840), &json!(2160), &json!(60000)));
    let mut custom = settings(&out, "fort cut", "h264");
    for (k, v) in [("width", json!(1280)), ("height", json!(720)), ("fps", json!(25)), ("bitrateKbps", json!(6000)), ("start", json!(1.0)),
        ("end", json!(3.0)), ("audioCodec", json!("aac")), ("audioKbps", json!(192)), ("hardware", json!("auto"))] {
        custom[k] = v;
    }
    let done = q(&session, "export", json!({"settings":custom})).unwrap();
    let e = &done["export"];
    assert_eq!(e["status"], "done", "{e}");
    assert!(e["encoder"].is_string());
    let info = probe(e["path"].as_str().unwrap());
    assert_eq!((&info["video"]["width"], &info["video"]["height"]), (&json!(1280), &json!(720)), "{info}");
    let seconds = info["duration"].as_f64().unwrap() / cutline_engine::editor::TICKS;
    assert!((seconds - 2.0).abs() < 0.1, "{seconds}");
    assert!(!info["audio_streams"].as_array().unwrap().is_empty());

    // Mastering preset.
    let mut master = options["presets"].as_array().unwrap().iter().find(|p| p["id"] == "master").unwrap()["settings"].clone();
    master["dir"] = json!(out);
    master["end"] = json!(1.0);
    let mastered = q(&session, "export", json!({"settings":master})).unwrap();
    assert_eq!(mastered["export"]["status"], "done", "{mastered}");
    assert!(mastered["export"]["path"].as_str().unwrap().ends_with(".mov"));

    // A failed export (the source went missing) is recorded, and retried once it is back.
    let hidden = format!("{source}.away");
    fs::rename(&source, &hidden).unwrap();
    let failed = q(&session, "export", json!({"settings":settings(&out, "offline", "h264")})).unwrap();
    assert_eq!(failed["export"]["status"], "failed", "{failed}");
    assert!(!out.join("offline.mp4").exists());
    fs::rename(&hidden, &source).unwrap();
    let saved = q(&session, "status", json!({"reopen":true})).unwrap();
    let id = saved["exports"].as_array().unwrap().iter().find(|e| e["status"] == "failed").unwrap()["id"].clone();
    let retried = q(&session, "export", json!({"retry":id})).unwrap();
    assert_eq!(retried["export"]["status"], "done", "{retried}");
    assert!(out.join("offline.mp4").is_file());

    // A cancelled export leaves no file and can also be retried from the saved project.
    let mut long = settings(&out, "cancelled", "prores");
    long["width"] = json!(1920);
    long["height"] = json!(1080);
    let cancelled = thread::scope(|scope| {
        let job = scope.spawn(|| q(&session, "export", json!({"settings":long})).unwrap());
        thread::sleep(Duration::from_millis(700));
        rig.ask(json!({"cmd":"export_cancel","session":session})).unwrap();
        job.join().unwrap()
    });
    assert_eq!(cancelled["export"]["status"], "cancelled", "{cancelled}");
    assert!(!out.join("cancelled.mov").exists());

    // A graded shot keeps its look by being rendered, and that render really holds its picture.
    let shot = edited["timeline"]["clips"].as_array().unwrap().iter().find(|c| c["track"] == "V1").unwrap()["id"].clone();
    q(&session, "edit", json!({"action":{"op":"grade","clip":shot,"controls":{"exposure":0.5}}})).unwrap();
    let baked = q(&session, "transfer", json!({"to":"xml"})).unwrap();
    let graded = baked["flattened"].as_array().unwrap().iter().find(|f| f["name"] == "wall.mp4").expect("graded shot rendered");
    assert!(graded["why"].as_str().unwrap().contains("colour grade"));
    let picture = probe(graded["file"].as_str().unwrap());
    assert_eq!(picture["video"]["width"], 640, "{picture}");
    assert!(fs::metadata(graded["file"].as_str().unwrap()).unwrap().len() > 400_000, "the rendered shot is empty");
    // Explicit transfer: both title cards survive as rendered clips and are read back.
    let moved = q(&session, "transfer", json!({"to":"xml","bakeEffects":false})).unwrap();
    let flat = moved["flattened"].as_array().unwrap();
    assert_eq!(flat.len(), 2, "{moved}");
    assert!(moved["review"].as_array().unwrap().iter().any(|r| r.as_str().unwrap().contains("colour grade")), "{moved}");
    assert!(flat.iter().all(|f| f["name"] == "Golconda Fort" && Path::new(f["file"].as_str().unwrap()).is_file()));
    assert!(moved["review"].as_array().unwrap().iter().all(|r| !r.as_str().unwrap().contains("Golconda Fort")));
    let back = tmp.path().join("back.fcproj");
    let import = cutline_engine::editor::batch(None, &back, &[cutline_engine::editor::command("file.import", json!({"paths":[moved["path"]]}))]).unwrap();
    assert!(!import[0]["result"]["documents"][0]["report"].to_string().contains("skipped"), "{import:?}");
    let read = cutline_engine::editor::inspect(&back).unwrap();
    let titles: Vec<_> = read["clips"].as_array().unwrap().iter().filter(|c| c["track"] == "V2").collect();
    assert_eq!(titles.len(), 2, "{read}");
    assert_eq!((titles[0]["start"].as_f64().unwrap(), titles[1]["start"].as_f64().unwrap()), (0.0, 2.0));
    // Sending to Resolve when Resolve is absent still leaves a usable XML and says so.
    let sent = q(&session, "transfer", json!({"to":"resolve"})).unwrap();
    assert_eq!(sent["imported"], false);
    assert!(sent["message"].as_str().unwrap().contains("not connected"));
}

#[test]
fn projects_stay_manageable_without_either_editor() {
    let tmp = tempfile::tempdir().unwrap();
    let rig = Rig::new(tmp.path(), false);
    // A FilmCraft project saved earlier, opened where FilmCraft is not installed.
    let session = tmp.path().join("Old cut");
    fs::create_dir_all(&session).unwrap();
    fs::write(session.join("a.fcproj"), b"project").unwrap();
    fs::write(session.join("session.json"), json!({"version":1,"name":"Old cut","head":0,"task":null,"archive":[],
        "history":[{"file":"a.fcproj","label":"Created session","at":1}]}).to_string()).unwrap();
    let status = rig.ask(json!({"cmd":"status","session":session})).unwrap();
    assert_eq!((&status["editor"], &status["connection"]["alive"], &status["name"]), (&json!("filmcraft"), &json!(false), &json!("Old cut")));
    assert!(status["connection"]["guidance"].as_str().unwrap().contains("FilmCraft was not found"));
    rig.ask(json!({"cmd":"save","session":session,"draft":"note to self"})).unwrap();
    assert_eq!(rig.ask(json!({"cmd":"status","session":session})).unwrap()["draft"], "note to self");
    assert!(rig.ask(json!({"cmd":"export","session":session})).unwrap_err().contains("FilmCraft was not found"));
    // A Resolve project can be created and reopened with no editor at all.
    let fort = tmp.path().join("Fort");
    rig.ask(json!({"cmd":"create","session":fort,"name":"Fort","editor":"resolve"})).unwrap();
    let again = rig.ask(json!({"cmd":"status","session":fort,"reopen":true})).unwrap();
    assert_eq!((&again["editor"], &again["connection"]["alive"]), (&json!("resolve"), &json!(false)));
}
