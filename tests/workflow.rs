use cutline_engine::{
    agent,
    editor::{self, Action},
    model::Config,
    project::Session,
};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    thread,
};

fn provider(
    replies: Vec<Value>,
    pause: Option<std::path::PathBuf>,
) -> (Config, thread::JoinHandle<()>) {
    serve(replies, pause, None)
}
type Log = std::sync::Arc<std::sync::Mutex<Vec<Value>>>;
fn serve(
    replies: Vec<Value>,
    pause: Option<std::path::PathBuf>,
    log: Option<Log>,
) -> (Config, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        for (i, answer) in replies.into_iter().enumerate() {
            let (mut stream, _) = listener.accept().unwrap();
            let mut r = BufReader::new(&stream);
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(s) = line.to_lowercase().strip_prefix("content-length:") {
                    len = s.trim().parse::<usize>().unwrap();
                }
            }
            let mut buf = vec![0; len];
            r.read_exact(&mut buf).unwrap();
            let req: Value = serde_json::from_slice(&buf).unwrap();
            assert_eq!(req["model"], "fixture");
            assert!(req["messages"].is_array());
            if let Some(log) = &log {
                log.lock().unwrap().push(req.clone());
            }
            if i == 1 {
                if let Some(p) = &pause {
                    fs::write(p, "pause").unwrap();
                }
            }
            let body = json!({"choices":[{"message":{"content":answer.to_string()}}]}).to_string();
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",body.len(),body).unwrap();
        }
    });
    (
        Config {
            mode: "api".into(),
            base: format!("http://{addr}/v1"),
            model: "fixture".into(),
            ..Default::default()
        },
        handle,
    )
}
#[test]
#[ignore = "requires a FilmCraft installation"]
fn actual_edit_render_transfer_and_recover() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("original footage.mp4");
    let mut generator = Session::new(&tmp.path().join("generator"), "Fixture", None).unwrap();
    let settings = editor::command(
        "sequence.settings",
        json!({"width":320,"height":180,"fps":24}),
    );
    let title = editor::command(
        "graphics.newText",
        json!({"text":"Source","time":0,"seconds":3,"size":36}),
    );
    generator
        .edit(&[settings, title], "Test fixture", None, None)
        .unwrap();
    editor::cli(
        Some(&generator.current()),
        None,
        &["export", src.to_str().unwrap(), "--format", "h264"],
        None,
    )
    .unwrap();
    let original = fs::read(&src).unwrap();
    let dir = tmp.path().join("session");
    let mut s = Session::new(&dir, "Assembly", None).unwrap();
    assert!(Session::open(&dir).is_err());
    let corrupt = tmp.path().join("truncated.mp4");
    fs::write(&corrupt, b"\0\0\0\x18ftypmp42truncated").unwrap();
    let before = s.status().unwrap();
    let error = s
        .edit(
            &[editor::command("file.import", json!({"paths":[corrupt]}))],
            "Import corrupt media",
            None,
            None,
        )
        .unwrap_err();
    assert!(error.to_string().contains("truncated.mp4"), "{error}");
    assert_eq!(s.status().unwrap(), before);
    let state = s
        .edit(
            &[editor::command("file.import", json!({"paths":[src]}))],
            "Import",
            None,
            None,
        )
        .unwrap();
    let id = state["media"][0]["id"].as_u64().unwrap();
    s.begin(
        "Place two seconds of footage. Add Chapter at one second and Chapter 2 at 1.5 seconds.",
    )
    .unwrap();
    let place =
        json!({"kind":"edit","action":{"op":"place","at":0,"item":id,"source":0.5,"duration":2}});
    let marker = json!({"kind":"edit","action":{"op":"marker","text":"Chapter","at":1}});
    let head = s.d.head;
    let (cfg, server) = provider(
        vec![
            json!({"plan":[{"operation":"place","instruction":"Place two seconds of footage"},{"operation":"marker","instruction":"Add the chapter marker"}]}),
        ],
        None,
    );
    agent::run_mode(&mut s, cfg, true).unwrap();
    server.join().unwrap();
    assert_eq!(s.d.head, head);
    assert_eq!(s.d.task.as_ref().unwrap().plan.len(), 2);
    let (cfg, server) = provider(vec![place, marker.clone()], Some(dir.join("pause.request")));
    agent::run(&mut s, cfg).unwrap();
    server.join().unwrap();
    assert_eq!(s.d.task.as_ref().unwrap().steps.len(), 1);
    let copy = tmp.path().join("saved copy");
    s.save_as(&copy, "Add a closing shot").unwrap();
    let saved = Session::open(&copy).unwrap();
    assert_eq!(saved.d.draft, "Add a closing shot");
    assert_eq!(saved.d.task.as_ref().unwrap().stage, 1);
    assert_eq!(
        editor::inspect(&saved.current()).unwrap(),
        editor::inspect(&s.current()).unwrap()
    );
    assert!(s.save_as(&copy, "").is_err());
    drop(s);
    fs::remove_file(dir.join("pause.request")).unwrap();
    let mut s = Session::open(&dir).unwrap();
    let (cfg, server) = provider(
        vec![
            marker,
            json!({"verdict":"revise","finding":"The chapter marker still needs its requested chapter number.","corrections":[{"operation":"marker","instruction":"Add Chapter 2 at 1.5 seconds"}]}),
            json!({"op":"marker","text":"Chapter 2","at":1.5}),
            json!({"verdict":"pass","finding":"Both chapter markers and the two-second excerpt are present.","corrections":[]}),
        ],
        None,
    );
    agent::run(&mut s, cfg).unwrap();
    server.join().unwrap();
    assert!(s.d.task.is_none());
    assert_eq!(
        s.d.archive[0]["task"]["reviews"].as_array().unwrap().len(),
        2
    );
    assert_eq!(s.d.archive[0]["task"]["steps"].as_array().unwrap().len(), 3);
    let state = editor::inspect(&s.current()).unwrap();
    assert_eq!(state["markers"][0]["text"], "Chapter");
    assert_eq!(state["markers"][1]["text"], "Chapter 2");
    assert_eq!(
        state["clips"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["track"] == "V1")
            .count(),
        1
    );
    assert!((state["duration"].as_f64().unwrap() - 2.0).abs() < 0.05);
    let old = s.d.head;
    for a in [
        json!({"op":"title","text":"Hello","at":0.25,"duration":1}),
        json!({"op":"caption","text":"Opening","at":0.0,"duration":1.5}),
        json!({"op":"split","at":1.0}),
    ] {
        let before = editor::inspect(&s.current()).unwrap();
        let action: Action = serde_json::from_value(a).unwrap();
        s.edit(
            &editor::commands(&action, &before).unwrap(),
            "Edit",
            None,
            Some(&before),
        )
        .unwrap();
    }
    let png = tmp.path().join("frame.png");
    editor::cli(
        Some(&s.current()),
        None,
        &[
            "render",
            "--seconds",
            "0.5",
            "--out",
            png.to_str().unwrap(),
            "--scale",
            "0.25",
        ],
        None,
    )
    .unwrap();
    assert!(fs::metadata(png).unwrap().len() > 100);
    let output = tmp.path().join("transfer.xml");
    editor::transfer(&s.current(), &output).unwrap();
    let xml = fs::read_to_string(output).unwrap();
    assert!(xml.contains("xmeml"));
    assert!(xml.contains("original"));
    let mp4 = tmp.path().join("final.mp4");
    editor::cli(
        Some(&s.current()),
        None,
        &["export", mp4.to_str().unwrap(), "--format", "h264"],
        None,
    )
    .unwrap();
    assert!(fs::metadata(mp4).unwrap().len() > 512);
    let before = s.d.head;
    assert!(s
        .edit(
            &[editor::command("timeline.place", json!({"item":99999999}))],
            "Invalid",
            None,
            None
        )
        .is_err());
    assert_eq!(s.d.head, before);
    s.restore(old).unwrap();
    assert_eq!(editor::inspect(&s.current()).unwrap(), state);
    let late: Action =
        serde_json::from_value(json!({"op":"place","item":id,"at":7198.0,"duration":2.0})).unwrap();
    let extended = s
        .edit(
            &editor::commands(&late, &state).unwrap(),
            "Last two seconds",
            None,
            Some(&state),
        )
        .unwrap();
    editor::verify(&late, &state, &extended).unwrap();
    assert!((extended["duration"].as_f64().unwrap() - 7200.0).abs() < 0.05);
    assert_eq!(fs::read(&src).unwrap(), original);
    assert!(Path::new(&s.current()).exists());
}
#[test]
fn rejects_unlisted_commands_and_paths() {
    for v in [
        json!({"op":"file.export","path":"source.mp4"}),
        json!({"op":"marker","at":0,"text":"x","path":"overwrite.mp4"}),
    ] {
        assert!(serde_json::from_value::<Action>(v).is_err());
    }
}

/// A three-second 320×180 clip rendered by FilmCraft itself.
fn footage(dir: &Path) -> std::path::PathBuf {
    let src = dir.join("beach walk.mp4");
    let mut generator = Session::new(&dir.join("generator"), "Fixture", None).unwrap();
    let settings = editor::command(
        "sequence.settings",
        json!({"width":320,"height":180,"fps":24}),
    );
    let title = editor::command(
        "graphics.newText",
        json!({"text":"Source","time":0,"seconds":3,"size":36}),
    );
    generator
        .edit(&[settings, title], "Test fixture", None, None)
        .unwrap();
    editor::cli(
        Some(&generator.current()),
        None,
        &["export", src.to_str().unwrap(), "--format", "h264"],
        None,
    )
    .unwrap();
    src
}
#[test]
#[ignore = "requires a FilmCraft installation"]
fn native_commands_are_checked_against_the_catalog() {
    use cutline_engine::native::{self, Step};
    let step = |v: Value| serde_json::from_value::<Step>(v).unwrap();
    let ready = native::prepare(&[
        step(json!({"id":"timeline.razor","params":{"time":"1.5s","track":"V1"}})),
        step(json!({"id":"clip.sceneEditDetection","params":{"sensitivity":40}})),
    ])
    .unwrap();
    assert_eq!(ready[0]["params"]["time"], 381024000000i64);
    assert_eq!(ready[1]["params"]["wait"], true);
    for bad in [
        json!({"id":"file.exportMedia","params":{}}),
        json!({"id":"file.open","params":{}}),
        json!({"id":"edit.undo","params":{}}),
        json!({"id":"timeline.teleport","params":{}}),
        json!({"id":"lumetri.setInputLut","params":{"clip":1,"path":"/tmp/look.cube"}}),
        json!({"id":"graphics.newText","params":{"text":"C:\\Users\\me\\secret.txt"}}),
    ] {
        assert!(native::prepare(&[step(bad.clone())]).is_err(), "{bad}");
    }
    let unknown = native::prepare(&[step(json!({"id":"timeline.slipp"}))]).unwrap_err();
    assert!(format!("{unknown:#}").contains("timeline.slip"));
    let found = native::search("slip the shot a few frames", 5).unwrap();
    assert_eq!(found[0]["id"], "timeline.slip");
    let ids = |q: &str| -> Vec<String> {
        native::search(q, 8)
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(ids("detect the scene changes").contains(&"clip.sceneEditDetection".to_owned()));
    assert!(ids("transcribe the dialogue").iter().any(|i| i.contains("ranscri")));
    assert!(ids("export the film").iter().all(|i| !i.to_lowercase().contains("export")));
}
#[test]
#[ignore = "requires a FilmCraft installation"]
fn agent_researches_sees_frames_and_runs_native_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let src = footage(tmp.path());
    let dir = tmp.path().join("session");
    let mut s = Session::new(&dir, "Native", None).unwrap();
    let state = s
        .edit(
            &[
                editor::command("file.import", json!({"paths":[src]})),
                editor::command(
                    "sequence.settings",
                    json!({"width":320,"height":180,"fps":24}),
                ),
            ],
            "Import",
            None,
            None,
        )
        .unwrap();
    let item = state["media"][0]["id"].as_u64().unwrap();
    let place: Action = serde_json::from_value(
        json!({"op":"place","item":item,"at":0,"source":0.5,"duration":2,"track":"V1"}),
    )
    .unwrap();
    let placed = s
        .edit(
            &editor::commands(&place, &state).unwrap(),
            "Place",
            None,
            Some(&state),
        )
        .unwrap();
    let clip = placed["clips"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["track"] == "V1")
        .unwrap()["id"]
        .as_u64()
        .unwrap();
    s.begin("Slip the beach walk shot six frames later, then cut it at one second.")
        .unwrap();
    let log: Log = Default::default();
    let (mut cfg, server) = serve(
        vec![
            json!({"plan":[{"operation":"native","instruction":"Slip the beach walk clip at 0s six frames later and cut it at 1s"}]}),
            json!({"kind":"search","query":"slip clip frames"}),
            json!({"kind":"view","seconds":[0.5]}),
            json!({"kind":"query","commands":[{"id":"project.items","params":{}}]}),
            // A command that changes nothing must be reported back, not recorded as done.
            json!({"op":"native","commands":[{"id":"playhead.set","params":{"seconds":1}}]}),
            json!({"op":"native","commands":[
                {"id":"timeline.slip","params":{"clip":clip,"deltaFrames":6}},
                {"id":"timeline.razor","params":{"time":"1s","track":"V1"}}]}),
            json!({"verdict":"pass","finding":"The shot is slipped six frames and cut at 1s.","corrections":[]}),
        ],
        None,
        Some(log.clone()),
    );
    cfg.vision = true;
    agent::run(&mut s, cfg).unwrap();
    server.join().unwrap();
    let asked = log.lock().unwrap();
    let text = |i: usize| asked[i]["messages"][1]["content"].to_string();
    let pictures = |i: usize| {
        asked[i]["messages"][1]["content"]
            .as_array()
            .map_or(0, |parts| {
                parts.iter().filter(|p| p["type"] == "image_url").count()
            })
    };
    assert!(asked[0]["response_format"]["json_schema"]["schema"].is_object());
    assert!(text(0).contains("possibleCommands") && text(0).contains("timeline.slip"));
    assert_eq!(pictures(0), 1, "the plan sees the cut");
    assert_eq!(pictures(1), 0);
    assert!(text(2).contains("deltaFrames"), "search results reach the model");
    assert_eq!(pictures(3), 1, "the requested frame is attached");
    assert!(text(4).contains("beach walk.mp4"), "query results reach the model");
    assert!(text(5).contains("no observable change"));
    assert_eq!(pictures(6), 2, "the review sees both halves of the cut");
    assert!(s.d.task.is_none());
    let done = &s.d.archive[0]["task"];
    assert_eq!(done["steps"].as_array().unwrap().len(), 1);
    assert!(done["steps"][0]["result"]
        .as_str()
        .unwrap()
        .contains("timeline.slip"));
    let after = editor::inspect(&s.current()).unwrap();
    let mut shots: Vec<&Value> = after["clips"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["track"] == "V1")
        .collect();
    shots.sort_by(|a, b| a["start"].as_f64().partial_cmp(&b["start"].as_f64()).unwrap());
    assert_eq!(shots.len(), 2);
    assert!((shots[0]["sourceIn"].as_f64().unwrap() - 0.75).abs() < 0.05);
    assert!((shots[0]["end"].as_f64().unwrap() - 1.0).abs() < 0.05);
    assert!((after["duration"].as_f64().unwrap() - 2.0).abs() < 0.05);
}

#[test]
fn falls_back_when_a_service_refuses_schemas_and_reads_wrapped_json() {
    use cutline_engine::model::Model;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let mut seen = vec![];
        for i in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut r = BufReader::new(&stream);
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(s) = line.to_lowercase().strip_prefix("content-length:") {
                    len = s.trim().parse::<usize>().unwrap();
                }
            }
            let mut buf = vec![0; len];
            r.read_exact(&mut buf).unwrap();
            let req: Value = serde_json::from_slice(&buf).unwrap();
            seen.push(req.get("response_format").is_some());
            let (status, body) = if i == 0 {
                ("400 Bad Request", json!({"error":"response_format is not supported"}))
            } else {
                (
                    "200 OK",
                    json!({"choices":[{"message":{"content":"Here is the plan:\n```json\n{\"plan\":[]}\n```\nDone."}}]}),
                )
            };
            let body = body.to_string();
            write!(stream,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",body.len(),body).unwrap();
        }
        seen
    });
    let model = Model::connect(
        Config {
            mode: "api".into(),
            base: format!("http://{addr}/v1"),
            model: "fixture".into(),
            ..Default::default()
        },
        Path::new("."),
    )
    .unwrap();
    for _ in 0..2 {
        let reply = model.ask("Plan", &json!({}), json!({"type":"object"}), &[]).unwrap();
        assert_eq!(reply, json!({"plan":[]}));
    }
    assert_eq!(server.join().unwrap(), [true, false, false]);
}

#[cfg(unix)]
#[test]
fn signed_in_assistants_answer_through_their_command_line() {
    use cutline_engine::model::Model;
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let ask = |provider: &str, script: &str| {
        let exe = tmp.path().join(provider);
        // Written by a child process: a write handle held here could be inherited by
        // another test's child and make the script "busy" when it is started.
        let mut writer = std::process::Command::new("sh")
            .args(["-c", "cat > \"$0\"", exe.to_str().unwrap()])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        writer.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        assert!(writer.wait().unwrap().success());
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        Model::connect(
            Config {
                mode: "cli".into(),
                provider: provider.into(),
                command: exe.to_str().unwrap().into(),
                model: "fast".into(),
                ..Default::default()
            },
            tmp.path(),
        )
        .unwrap()
        .ask("RULES", &json!({"brief":"cut"}), json!({}), &[])
    };
    // Each stand-in echoes what it was given, so the test sees the real invocation.
    let claude = ask(
        "claude",
        "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = --system-prompt-file ] && rules=$(cat \"$2\"); [ \"$1\" = --model ] && model=$2; shift; done\nprintf 'Here you go: {\"rules\":\"%s\",\"model\":\"%s\",\"input\":%s}' \"$rules\" \"$model\" \"$(head -n 1)\"\n",
    )
    .unwrap();
    assert_eq!(
        claude,
        json!({"rules":"RULES","model":"fast","input":{"brief":"cut"}})
    );
    let codex = ask(
        "codex",
        "#!/bin/sh\n[ \"$1\" = exec ] || exit 9\nread first\nprintf '{\"first\":\"%s\"}' \"$first\"\n",
    )
    .unwrap();
    assert_eq!(codex, json!({"first":"RULES"}));
    let signed_out = ask("gemini", "#!/bin/sh\necho 'Not logged in' >&2\nexit 1\n").unwrap_err();
    assert!(format!("{signed_out:#}").contains("signed in"));
    assert!(Model::connect(
        Config {
            mode: "cli".into(),
            provider: "sh".into(),
            ..Default::default()
        },
        tmp.path()
    )
    .is_err());
}

/// Drives the bridge script that runs inside DaVinci Resolve against a stand-in for
/// Resolve's scripting objects. It proves the protocol, the recut logic and the agent loop;
/// only a run inside Resolve itself can prove the calls match the real program.
#[test]
#[ignore = "requires python3"]
fn resolve_bridge_and_agent_edit_a_timeline() {
    use cutline_engine::resolve::{self, Op};
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for exclusive in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("transfer");
        fs::create_dir_all(&folder).unwrap();
        std::env::set_var("CUTLINE_RESOLVE_DIR", &folder);
        assert!(!resolve::alive());
        assert!(format!("{:#}", resolve::inspect().unwrap_err()).contains("Rillframe Bridge"));
        let mut python = std::process::Command::new("python3");
        python
            .arg(root.join("tests/fake_resolve.py"))
            .arg(root.join("resolve/Rillframe Bridge.py"))
            .arg(&folder)
            .stdout(std::process::Stdio::null());
        if exclusive {
            python.env("FAKE_END_EXCLUSIVE", "1");
        }
        let mut bridge = python.spawn().unwrap();
        for _ in 0..200 {
            if resolve::alive() {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(resolve::inspect().unwrap()["timeline"].is_null());
        resolve::call(&[json!({"op":"import_media","paths":["/footage/beach.mp4"]})]).unwrap();
        // The agent's own vocabulary has no way to name a file.
        for bad in [
            json!([{"op":"import_media","paths":["/x.mp4"]}]),
            json!([{"op":"import_timeline","path":"/x.xml"}]),
            json!([{"op":"marker","at":0,"text":"x","path":"/x"}]),
        ] {
            assert!(serde_json::from_value::<Vec<Op>>(bad).is_err());
        }
        let session = tmp.path().join("session");
        fs::create_dir_all(&session).unwrap();
        let log: Log = Default::default();
        let (cfg, server) = serve(
            vec![
                json!({"plan":["Create a timeline named Cut and place 4 seconds of beach.mp4 from 1s at 0s","Cut every clip at 2s"]}),
                json!({"ops":[{"op":"new_timeline","name":"Cut"},{"op":"place","media":"beach.mp4","at":0,"source":1,"duration":4}]}),
                json!({"ops":[{"op":"split","at":2,"clip":"nope"}]}),
                json!({"ops":[{"op":"split","at":2}]}),
                json!({"verdict":"revise","finding":"The start marker is missing.","corrections":["Add a marker named Start at 0s"]}),
                json!({"ops":[{"op":"marker","at":0,"text":"Start","color":"green"}]}),
                json!({"verdict":"pass","finding":"Four seconds, cut at two, marked.","corrections":[]}),
            ],
            None,
            Some(log.clone()),
        );
        let summary = resolve::run(&session, cfg, "Four seconds of the beach, cut in the middle, with a start marker.").unwrap();
        server.join().unwrap();
        assert_eq!(summary["result"], "Completed");
        assert_eq!(summary["steps"].as_array().unwrap().len(), 3);
        assert_eq!(fs::read_dir(session.join("resolve-runs")).unwrap().count(), 1);
        let asked = log.lock().unwrap();
        assert!(asked[3]["messages"][1]["content"].as_str().unwrap().contains("Unknown clip nope"));
        drop(asked);
        let view = resolve::inspect().unwrap();
        let lane = |view: &Value, track: &str| -> Vec<(String, f64, f64, f64)> {
            let mut rows: Vec<_> = view["clips"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["track"] == track)
                .map(|c| {
                    (
                        c["id"].as_str().unwrap().to_owned(),
                        c["start"].as_f64().unwrap(),
                        c["end"].as_f64().unwrap(),
                        c["sourceIn"].as_f64().unwrap(),
                    )
                })
                .collect();
            rows.sort_by(|a, b| a.1.total_cmp(&b.1));
            rows
        };
        let picture = lane(&view, "V1");
        assert_eq!(
            picture.iter().map(|c| (c.1, c.2, c.3)).collect::<Vec<_>>(),
            [(0., 2., 1.), (2., 4., 3.)],
            "exclusive={exclusive}"
        );
        assert_eq!(lane(&view, "A1").len(), 2);
        assert_eq!(view["markers"][0]["text"], "Start");
        assert_eq!(view["duration"], 4.0);
        // Recut operations, sent the way the interface would.
        let ops = |v: Value| resolve::apply(serde_json::from_value(v).unwrap());
        let after = ops(json!([
            {"op":"trim","clip":picture[0].0,"edge":"in","seconds":0.5},
            {"op":"move","clip":picture[1].0,"at":6,"track":"V2"},
        ]))
        .unwrap();
        let first = lane(&after["timeline"], "V1");
        assert_eq!((first[0].1, first[0].2, first[0].3), (0.5, 2., 1.5));
        let moved = lane(&after["timeline"], "V2");
        assert_eq!((moved[0].1, moved[0].2, moved[0].3), (6., 8., 3.));
        assert_eq!(after["timeline"]["tracks"]["video"], 2);
        let graded = ops(json!([
            {"op":"cdl","clip":moved[0].0,"slope":[1.1,1.0,0.9],"saturation":1.2},
            {"op":"property","clip":moved[0].0,"name":"ZoomX","value":1.25},
        ]))
        .unwrap();
        assert_eq!(graded["results"][0]["Slope"], "1.1000 1.0000 0.9000");
        assert_eq!(graded["results"][1]["ZoomX"], 1.25);
        let removed = ops(json!([{"op":"remove","clip":first[0].0}])).unwrap();
        assert!(lane(&removed["timeline"], "V1").is_empty());
        for (bad, why) in [
            (json!([{"op":"marker","at":0,"text":"Again"}]), "already"),
            (json!([{"op":"place","media":"beach.mp4","at":6,"duration":1,"track":"V2","audio":false}]), "refused"),
            (json!([{"op":"place","media":"beach.mp4","at":20,"source":9,"duration":5}]), "outside"),
            (json!([{"op":"property","clip":moved[0].0,"name":"Secret","value":1}]), "properties"),
        ] {
            let error = format!("{:#}", ops(bad).unwrap_err());
            assert!(error.contains(why), "{error}");
        }
        fs::remove_file(folder.join("bridge.json")).unwrap();
        assert!(bridge.wait().unwrap().success());
    }
}

#[test]
#[ignore = "requires a FilmCraft installation"]
fn scene_revision_binds_occurrence_and_preserves_audio() {
    use cutline_engine::{
        project::{capture_focus, focus_context},
        proposal,
    };
    let tmp = tempfile::tempdir().unwrap();
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("desktop/Sample");
    let mut s = Session::new(&tmp.path().join("scene"), "Test scene", None).unwrap();
    let mut view = s
        .edit(
            &[
                editor::command(
                    "file.import",
                    json!({"paths":[assets.join("Market.mp4"),assets.join("Flight.mp4")]}),
                ),
                editor::command(
                    "sequence.settings",
                    json!({"width":320,"height":180,"fps":24}),
                ),
            ],
            "Import",
            None,
            None,
        )
        .unwrap();
    let source = view["media"][0]["id"].clone();
    let other = view["media"][1]["id"].clone();
    let edit = |s: &mut Session, view: &Value, spec: Value| {
        let action: Action = serde_json::from_value(spec).unwrap();
        s.edit(
            &editor::commands(&action, view).unwrap(),
            "test",
            Some(&action),
            Some(view),
        )
        .unwrap()
    };
    for at in [0, 3] {
        view = edit(
            &mut s,
            &view,
            json!({"op":"place","item":source,"at":at,"duration":3}),
        );
    }
    let clip = view["clips"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["track"] == "V1" && c["start"].as_f64() == Some(3.))
        .unwrap()["id"]
        .clone();
    let focus = capture_focus(&s, &json!({"revision":s.d.head,"at":4.,"clip":clip})).unwrap();
    view = edit(
        &mut s,
        &view,
        json!({"op":"move","clip":clip,"at":8,"track":"V1"}),
    );
    assert_eq!(
        focus_context(&focus, &view)["selected"]["currentTimeOfOriginalFrame"],
        9.
    );
    assert!(capture_focus(&s, &json!({"revision":0,"at":4,"clip":clip})).is_err());
    let removed = edit(&mut s, &view, json!({"op":"remove","clip":clip}));
    assert!(focus_context(&focus, &removed)["selected"]["current"].is_null());
    s.restore(s.d.head - 1).unwrap();
    let read_audio = |session: &Session, name: &str| {
        let wav = tmp.path().join(name);
        editor::cli(
            Some(&session.current()),
            None,
            &[
                "export",
                wav.to_str().unwrap(),
                "--format",
                "wav",
                "--start",
                "8",
                "--end",
                "11",
            ],
            None,
        )
        .unwrap();
        let data = fs::read(wav).unwrap();
        let mut pos = 12;
        while pos + 8 <= data.len() {
            let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if &data[pos..pos + 4] == b"data" {
                return data[pos + 8..pos + 8 + size].to_vec();
            }
            pos += 8 + size + (size % 2);
        }
        panic!("Missing PCM data");
    };
    let original_audio = read_audio(&s, "before.wav");
    assert!(
        original_audio.iter().any(|b| *b != 0),
        "Fixture must contain audible samples"
    );
    let head = s.d.head;
    s.begin_focused(
        "Add a one-second picture-only cutaway at the anchored frame",
        focus,
    )
    .unwrap();
    let task = s.d.task.as_mut().unwrap();
    task.plan
        .push("Overlay a one-second shot at the anchored frame".into());
    task.operations.push("cutaway".into());
    s.save().unwrap();
    let mut s = {
        let dir = s.dir.clone();
        drop(s);
        Session::open(&dir).unwrap()
    };
    let action = json!({"op":"cutaway","item":other,"source":0.5,"duration":1,"at":9});
    let (cfg, server) = provider(vec![action.clone()], None);
    let first = proposal::render(&s, cfg).unwrap();
    server.join().unwrap();
    assert!(Path::new(first["path"].as_str().unwrap()).is_file());
    assert_eq!(editor::inspect(&s.current()).unwrap(), view);
    let token = first["preview"].as_str().unwrap();
    s.d.task
        .as_mut()
        .unwrap()
        .brief
        .push_str(". Hold the ending");
    s.save().unwrap();
    assert!(proposal::resolve(&mut s, token, true).is_err());
    proposal::resolve(&mut s, token, false).unwrap();
    assert_eq!(s.d.head, head);
    let (cfg, server) = provider(vec![action], None);
    let second = proposal::render(&s, cfg).unwrap();
    server.join().unwrap();
    proposal::resolve(&mut s, second["preview"].as_str().unwrap(), true).unwrap();
    assert_eq!(read_audio(&s, "after.wav"), original_audio);
    let after = editor::inspect(&s.current()).unwrap();
    for old in view["clips"].as_array().unwrap() {
        assert!(after["clips"].as_array().unwrap().contains(old));
    }
    assert_eq!(after["duration"], view["duration"]);
    assert_eq!(
        after["clips"].as_array().unwrap().len(),
        view["clips"].as_array().unwrap().len() + 1
    );
    assert_eq!(s.d.history[s.d.head].parent, Some(head));
    assert_eq!(
        s.d.archive.last().unwrap()["task"]["steps"][0]["affected"][0]["item"],
        other
    );
    s.restore(head).unwrap();
    assert_eq!(editor::inspect(&s.current()).unwrap(), view);
}
