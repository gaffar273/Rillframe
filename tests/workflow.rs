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
