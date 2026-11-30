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
