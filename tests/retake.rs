//! The LETTER-to-WINDOW retake, end to end with FilmCraft: a moved, graded cutaway over audible
//! media has its picture swapped for the source that shows WINDOW one second in.
//!
//! The model here is scripted, and it is scripted to be wrong: it proposes a real source that
//! shows another word and names the wrong occurrence. Text is read by tests/fake_ocr.py, which
//! has Tesseract's command line and compares the pixels it is given with reference frames of the
//! fixture vocabulary. It never learns which word an edit expects. The engine alone decides.
use cutline_engine::{
    agent,
    editor::{self, Action},
    model::Config,
    project::{capture_focus, Session},
    proposal,
};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread,
};

const WORDS: [&str; 6] = ["ARRIVAL", "GARDEN", "WINDOW", "ANSWER", "LETTER", "DEPARTURE"];
const BRIEF: &str = "Swap the picture in this selected cutaway for the source showing the word WINDOW, starting one second into that source. Keep the timing, effects, sound, and ending.";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}
fn run(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A 320×180 slate source: each (word, from, seconds) is a title on black.
fn slate(dir: &Path, file: &str, titles: &[(&str, f64, f64)], refs: Option<&Path>) -> PathBuf {
    let project = dir.join(format!("{file}.fcproj"));
    let mut lines = vec![json!({"id":"file.newSequence","params":{"name":"Slate","width":320,"height":180,"fps":24}})];
    for (word, at, seconds) in titles {
        lines.push(json!({"id":"graphics.newText","params":{"text":word,"time":(at*editor::TICKS) as i64,"seconds":seconds,"size":40,"track":1,"newClip":true}}));
    }
    editor::batch(None, &project, &lines).unwrap();
    let out = dir.join(file);
    editor::cli(Some(&project), None, &["export", out.to_str().unwrap(), "--format", "h264"], None).unwrap();
    if let Some(refs) = refs {
        let png = refs.join(format!("{}.png", titles[0].0));
        editor::cli(Some(&project), None, &["render", "--seconds", "1", "--out", png.to_str().unwrap()], None).unwrap();
    }
    out
}

struct Fixture {
    dir: PathBuf,
    /// Opaque file per word, and the extra files used by single scenarios.
    files: std::collections::HashMap<String, PathBuf>,
    bed: PathBuf,
}
fn fixture(dir: &Path, seed: usize) -> Fixture {
    let refs = dir.join("refs");
    fs::create_dir_all(&refs).unwrap();
    // Names say nothing about content, and their order changes with the seed.
    let mut order: Vec<usize> = (0..WORDS.len()).collect();
    order.rotate_left(seed % WORDS.len());
    if seed % 2 == 1 {
        order.reverse();
    }
    let mut files = std::collections::HashMap::new();
    for (n, w) in order.iter().enumerate() {
        let name = format!("C{:03}.mp4", 100 * seed + n);
        files.insert(WORDS[*w].to_owned(), slate(dir, &name, &[(WORDS[*w], 0., 6.)], Some(&refs)));
    }
    // WINDOW appears in this file too, but only from 3 s: LETTER is on screen before that.
    files.insert("LATE".into(), slate(dir, &format!("C{:03}.mp4", 100 * seed + 7), &[("LETTER", 0., 3.), ("WINDOW", 3., 3.)], None));
    files.insert("SECOND WINDOW".into(), slate(dir, &format!("C{:03}.mp4", 100 * seed + 8), &[("WINDOW", 0., 6.)], None));
    let bed = dir.join("bed.mp4");
    run(Command::new("ffmpeg").args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24:d=14", "-f", "lavfi", "-i", "sine=f=330:d=14",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"]).arg(&bed));
    std::env::set_var("RILLFRAME_OCR", root().join("tests/fake_ocr.py"));
    std::env::set_var("FAKE_OCR_REFS", &refs);
    Fixture { dir: dir.to_owned(), files, bed }
}

type Log = Arc<Mutex<Vec<Value>>>;
/// An OpenAI-style endpoint. Planning requests get the scripted replies in order. Requests to
/// transcribe an image are answered by reading the image's pixels with the same OCR stand-in.
fn model(script: Vec<Value>, vision: bool) -> (Config, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let log: Log = Default::default();
    let seen = log.clone();
    let mut script: VecDeque<Value> = script.into();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut r = BufReader::new(&stream);
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse::<usize>().unwrap();
                }
            }
            let mut buf = vec![0; len];
            r.read_exact(&mut buf).unwrap();
            let req: Value = serde_json::from_slice(&buf).unwrap();
            seen.lock().unwrap().push(req.clone());
            let answer = if req["messages"][0]["content"] == "You transcribe text from images." {
                use base64::Engine as _;
                let url = req["messages"][1]["content"][1]["image_url"]["url"].as_str().unwrap();
                let png = base64::engine::general_purpose::STANDARD.decode(url.split(',').nth(1).unwrap()).unwrap();
                let tmp = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
                fs::write(tmp.path(), png).unwrap();
                let out = Command::new("python3").arg(root().join("tests/fake_ocr.py")).arg(tmp.path()).arg("stdout").output().unwrap();
                json!({"text":String::from_utf8_lossy(&out.stdout).trim()})
            } else {
                script.pop_front().unwrap_or(json!({"kind":"blocked","reason":"script exhausted"}))
            };
            let body = json!({"choices":[{"message":{"content":answer.to_string()}}]}).to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}", body.len(), body);
        }
    });
    (Config { mode: "api".into(), base: format!("http://{addr}/v1"), model: "fixture".into(), vision, ..Default::default() }, log)
}

fn edit(s: &mut Session, view: &Value, spec: Value) -> Value {
    let action: Action = serde_json::from_value(spec).unwrap();
    s.edit(&editor::commands(&action, view).unwrap(), "fixture", Some(&action), Some(view)).unwrap()
}
fn media(view: &Value, file: &Path) -> u64 {
    let name = file.file_name().unwrap().to_str().unwrap();
    view["media"].as_array().unwrap().iter().find(|m| m["name"] == name).unwrap()["id"].as_u64().unwrap()
}
fn clip(view: &Value, id: u64) -> Value {
    view["clips"].as_array().unwrap().iter().find(|c| c["id"] == id).cloned().unwrap()
}
fn pcm(s: &Session, dir: &Path, name: &str) -> Vec<u8> {
    let wav = dir.join(name);
    editor::cli(Some(&s.current()), None, &["export", wav.to_str().unwrap(), "--format", "wav", "--start", "7", "--end", "11"], None).unwrap();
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
}

struct Scene {
    s: Session,
    view: Value,
    /// The moved, graded LETTER cutaway, and the other occurrence of the same source nearby.
    selected: u64,
    neighbour: u64,
    focus: Value,
}
/// The state after the first request: a LETTER cutaway, graded and moved, over the bed's sound.
fn scene(f: &Fixture, name: &str, bin: &[&str]) -> Scene {
    let mut s = Session::new(&f.dir.join(name), "Retake", None).unwrap();
    let mut paths: Vec<PathBuf> = bin.iter().map(|w| f.files[*w].clone()).collect();
    paths.insert(paths.len() / 2, f.bed.clone());
    let mut view = s
        .edit(
            &[editor::command("file.import", json!({"paths":paths})), editor::command("sequence.settings", json!({"width":320,"height":180,"fps":24}))],
            "Import",
            None,
            None,
        )
        .unwrap();
    let bed = media(&view, &f.bed);
    let letter = media(&view, &f.files["LETTER"]);
    view = edit(&mut s, &view, json!({"op":"place","item":bed,"at":0,"duration":14}));
    view = edit(&mut s, &view, json!({"op":"cutaway","item":letter,"at":3,"source":0.5,"duration":1}));
    view = edit(&mut s, &view, json!({"op":"cutaway","item":letter,"at":6,"source":2,"duration":1}));
    let shots: Vec<Value> = view["clips"].as_array().unwrap().iter().filter(|c| c["item"] == letter).cloned().collect();
    let (first, second) = (shots[0]["id"].as_u64().unwrap(), shots[1]["id"].as_u64().unwrap());
    view = edit(&mut s, &view, json!({"op":"grade","clip":first,"controls":{"contrast":30.0}}));
    let track = clip(&view, first)["track"].clone();
    view = edit(&mut s, &view, json!({"op":"move","clip":first,"at":8.5,"track":track}));
    let focus = capture_focus(&s, &json!({"revision":s.d.head,"at":8.9,"clip":first})).unwrap();
    Scene { s, view, selected: first, neighbour: second, focus }
}
fn label(view: &Value, item: u64) -> String {
    let m = view["media"].as_array().unwrap().iter().find(|m| m["id"] == item).unwrap();
    format!("{} [item {}]", m["name"].as_str().unwrap(), item)
}
/// The planner proposes `item` and, against the selection, the neighbouring occurrence.
fn wrong_plan(view: &Value, item: u64, conflicting_clip: u64) -> Vec<Value> {
    vec![
        json!({"scope":"retake"}),
        json!({"plan":[{"operation":"replace_picture_keep_timing_and_audio","instruction":"Replace the selected cutaway picture.",
            "shot":{"choice":label(view, item),"clip":conflicting_clip,"source":0.0}}]}),
    ]
}
fn plan(sc: &mut Scene, brief: &str, script: Vec<Value>, vision: bool) -> Log {
    if sc.s.d.task.is_some() {
        sc.s.finish("Next scenario").unwrap();
    }
    sc.s.begin_focused(brief, sc.focus.clone()).unwrap();
    let (cfg, log) = model(script, vision);
    agent::run_mode(&mut sc.s, cfg, true).unwrap();
    log
}
fn question(s: &Session) -> String {
    let t = s.d.task.as_ref().unwrap();
    assert!(t.shots.iter().all(Option::is_none), "nothing may be executable while a question is open");
    assert_eq!(t.operations.last().map(String::as_str), Some("clarify"));
    t.question["text"].as_str().unwrap_or("").to_owned()
}

/// The full retake: wrong model proposals rejected, the right source found and bound, the bound
/// edit previewed, accepted and proved in the timeline, picture and sound.
fn retake(f: &Fixture, name: &str, vision: bool, bin: &[&str]) {
    let mut sc = scene(f, name, bin);
    let window = media(&sc.view, &f.files["WINDOW"]);
    let arrival = media(&sc.view, &f.files["ARRIVAL"]);
    let before = sc.view.clone();
    let sound = pcm(&sc.s, &f.dir, &format!("{name}-before.wav"));
    assert!(sound.iter().any(|b| *b != 0), "the bed must be audible");
    let head = sc.s.d.head;
    let log = { let script = wrong_plan(&sc.view, arrival, sc.neighbour); plan(&mut sc, BRIEF, script, vision) };

    let t = sc.s.d.task.as_ref().unwrap();
    assert_eq!(t.operations, ["replace_picture"], "{:?}", t.feedback);
    let bound = t.shots[0].clone().expect("a verified binding");
    assert_eq!(json!(bound), json!({"op":"replace_picture","clip":sc.selected,"item":window,"source":1.0}));
    let b = &t.bindings[0];
    assert_eq!((b["interval"].clone(), b["media"]["item"].clone()), (json!([1.0, 2.0]), json!(window)));
    assert!(b["observation"]["frames"].as_array().unwrap().iter().all(|f| f["text"] == "WINDOW"), "{b}");
    assert!(b["observation"]["frames"].as_array().unwrap().iter().all(|f| (1.0..2.0).contains(&f["t"].as_f64().unwrap())));
    let rejected = t.attempts.iter().find(|a| a["item"] == arrival).expect("the proposed source was read");
    assert_eq!(rejected["proposedBy"], "model");
    assert!(rejected["result"].as_str().unwrap().contains("ARRIVAL"), "{rejected}");
    assert!(b["request"]["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains(&format!("clip {}", sc.neighbour))));
    // The reader was never told what to look for, nor what any file is called.
    for req in log.lock().unwrap().iter().filter(|r| r["messages"][0]["content"] == "You transcribe text from images.") {
        let asked = req["messages"][1]["content"][0]["text"].as_str().unwrap();
        assert!(!asked.contains("WINDOW") && !asked.contains(".mp4") && !asked.contains("LETTER"), "{asked}");
    }
    if vision {
        assert!(log.lock().unwrap().iter().any(|r| r["messages"][0]["content"] == "You transcribe text from images."));
    }

    // Preview and acceptance consume the binding; no model is asked again.
    let (cfg, after_plan) = model(vec![], vision);
    let preview = proposal::render(&sc.s, cfg).unwrap();
    assert!(after_plan.lock().unwrap().iter().all(|r| r["messages"][0]["content"] == "You transcribe text from images."), "the preview must not plan again");
    assert_eq!(sc.s.d.head, head);
    proposal::resolve(&mut sc.s, preview["preview"].as_str().unwrap(), true).unwrap();
    let after = editor::inspect(&sc.s.current()).unwrap();
    let (old, new) = (clip(&before, sc.selected), clip(&after, sc.selected));
    assert_eq!((new["item"].as_u64(), new["sourceIn"].as_f64(), new["sourceOut"].as_f64()), (Some(window), Some(1.0), Some(2.0)));
    for key in ["start", "end", "track", "effects", "speed", "reverse", "link"] {
        assert_eq!(new[key], old[key], "{key}");
    }
    for c in before["clips"].as_array().unwrap().iter().filter(|c| c["id"] != sc.selected) {
        assert!(after["clips"].as_array().unwrap().contains(c), "another occurrence changed: {c}");
    }
    assert_eq!((after["duration"].clone(), after["clips"].as_array().unwrap().len()), (before["duration"].clone(), before["clips"].as_array().unwrap().len()));
    assert_eq!(pcm(&sc.s, &f.dir, &format!("{name}-after.wav")), sound, "rendered sound changed");
    let step = &sc.s.d.archive.last().unwrap()["task"]["steps"][0];
    assert!(step["renderedCheck"]["frames"].as_array().unwrap().iter().all(|f| f["text"] == "WINDOW"), "{step}");
}

#[test]
#[ignore = "requires FilmCraft, ffmpeg and python3"]
fn retake_is_bound_to_verified_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let all = ["ARRIVAL", "GARDEN", "WINDOW", "ANSWER", "LETTER", "DEPARTURE"];
    // Different opaque names, bin orders and therefore clip ids; one run reads with the
    // (blinded) vision model instead of the OCR program.
    for (seed, vision) in [(1usize, false), (2, false), (3, true)] {
        let f = fixture(&tmp.path().join(format!("seed{seed}")), seed);
        let mut bin = all.to_vec();
        bin.rotate_left(seed);
        if vision {
            std::env::remove_var("RILLFRAME_OCR");
        }
        retake(&f, &format!("run{seed}"), vision, &bin);
        std::env::set_var("RILLFRAME_OCR", root().join("tests/fake_ocr.py"));
    }

    let f = fixture(&tmp.path().join("cases"), 4);
    // Correct file, wrong interval: the only other WINDOW file shows LETTER at 1-2 s, and the
    // real WINDOW source is offline. Nothing is bound; the question names both facts.
    let late = f.files["LATE"].clone();
    let mut sc = scene(&f, "interval", &["ARRIVAL", "WINDOW", "LETTER", "LATE"]);
    let saved = editor::inspect(&sc.s.current()).unwrap();
    let away = f.files["WINDOW"].with_extension("away");
    fs::rename(&f.files["WINDOW"], &away).unwrap();
    let arrival = media(&sc.view, &f.files["ARRIVAL"]);
    { let script = wrong_plan(&sc.view, arrival, sc.selected); plan(&mut sc, BRIEF, script, false) };
    let q = question(&sc.s);
    let late_name = late.file_name().unwrap().to_str().unwrap();
    let window_name = f.files["WINDOW"].file_name().unwrap().to_str().unwrap();
    assert!(q.contains("No source shows “WINDOW” from 1.00 s to 2.00 s"), "{q}");
    assert!(q.contains(&format!("{late_name} shows “LETTER”")), "{q}");
    assert!(q.contains(window_name) && q.contains("offline"), "{q}");
    // Resuming without direction asks again; it never falls back to a guess.
    let (cfg, _) = model(vec![], false);
    agent::run_mode(&mut sc.s, cfg, false).unwrap();
    assert!(sc.s.d.task.as_ref().unwrap().feedback.contains("No source shows"));
    assert_eq!(editor::inspect(&sc.s.current()).unwrap(), saved);
    // Direction that fixes the interval is checked like any other request.
    sc.s.direct(&format!("Start three seconds into the source instead, and use {late_name}"), Value::Null).unwrap();
    let (cfg, _) = model(vec![json!({"scope":"retake"}), json!({"plan":[{"operation":"replace_picture_keep_timing_and_audio","instruction":"Use the late source.","shot":{"choice":label(&sc.view, media(&sc.view, &late)),"clip":sc.selected,"source":3.0}}]})], false);
    agent::run_mode(&mut sc.s, cfg, true).unwrap();
    let t = sc.s.d.task.as_ref().unwrap();
    assert_eq!(json!(t.shots[0]), json!({"op":"replace_picture","clip":sc.selected,"item":media(&sc.view, &late),"source":3.0}), "{}", t.feedback);
    fs::rename(&away, &f.files["WINDOW"]).unwrap();

    // Two sources show WINDOW at 1-2 s: both frames are shown and the user decides.
    let mut sc = scene(&f, "ambiguous", &["ARRIVAL", "WINDOW", "SECOND WINDOW", "LETTER"]);
    let arrival = media(&sc.view, &f.files["ARRIVAL"]);
    { let script = wrong_plan(&sc.view, arrival, sc.selected); plan(&mut sc, BRIEF, script, false) };
    let q = question(&sc.s);
    let frames = sc.s.d.task.as_ref().unwrap().question["frames"].as_array().unwrap().clone();
    assert!(q.contains("both show “WINDOW”"), "{q}");
    assert_eq!(frames.len(), 2);
    assert!(frames.iter().all(|f| Path::new(f["path"].as_str().unwrap()).is_file() && f["text"] == "WINDOW"));
    let second = f.files["SECOND WINDOW"].file_name().unwrap().to_str().unwrap().to_owned();
    sc.s.direct(&format!("use {second}"), Value::Null).unwrap();
    let (cfg, _) = model(wrong_plan(&sc.view, arrival, sc.selected), false);
    agent::run_mode(&mut sc.s, cfg, true).unwrap();
    assert_eq!(sc.s.d.task.as_ref().unwrap().shots[0].as_ref().map(|a| json!(a)["item"].clone()), Some(json!(media(&sc.view, &f.files["SECOND WINDOW"]))));

    // No source shows the word at all.
    { let script = wrong_plan(&sc.view, arrival, sc.selected); plan(&mut sc, &BRIEF.replace("WINDOW", "TOWER"), script, false) };
    assert!(question(&sc.s).contains("No source shows “TOWER”"));

    // Stale state after a preview: the destination moved, the source file was replaced, or the
    // plan changed. Acceptance stops each time and the saved timeline is untouched.
    let mut sc = scene(&f, "stale", &["ARRIVAL", "WINDOW", "LETTER"]);
    let window = f.files["WINDOW"].clone();
    for change in ["moved", "file", "selection"] {
        let arrival = media(&sc.view, &f.files["ARRIVAL"]);
        { let script = wrong_plan(&sc.view, arrival, sc.selected); plan(&mut sc, BRIEF, script, false) };
        assert!(sc.s.d.task.as_ref().unwrap().shots[0].is_some());
        let (cfg, _) = model(vec![], false);
        let preview = proposal::render(&sc.s, cfg).unwrap();
        let keep = fs::read(&window).unwrap();
        let head = sc.s.d.head;
        match change {
            "moved" => {
                let v = editor::inspect(&sc.s.current()).unwrap();
                let track = clip(&v, sc.selected)["track"].clone();
                edit(&mut sc.s, &v, json!({"op":"move","clip":sc.selected,"at":10,"track":track}));
            }
            "file" => fs::copy(&f.files["GARDEN"], &window).map(|_| ()).unwrap(),
            _ => {
                let other = sc.neighbour;
                let focus = capture_focus(&sc.s, &json!({"revision":sc.s.d.head,"at":6.5,"clip":other})).unwrap();
                sc.s.d.task.as_mut().unwrap().focus = focus;
                sc.s.save().unwrap();
            }
        }
        let saved = editor::inspect(&sc.s.current()).unwrap();
        let refused = proposal::resolve(&mut sc.s, preview["preview"].as_str().unwrap(), true).unwrap_err();
        let why = format!("{refused:#}");
        assert!(why.contains(if change == "file" { "changed after it was checked" } else { "changed" }), "{change}: {why}");
        assert_eq!(editor::inspect(&sc.s.current()).unwrap(), saved, "{change}");
        assert!(sc.s.d.head >= head);
        if change == "file" {
            // Reopening reports it; executing stops before applying it.
            sc = reopen(sc);
            assert!(!sc.s.binding_problems().is_empty());
            let (cfg, _) = model(vec![], false);
            agent::run_mode(&mut sc.s, cfg, false).unwrap();
            assert!(sc.s.d.task.as_ref().unwrap().feedback.contains("changed after it was checked"));
            assert_eq!(editor::inspect(&sc.s.current()).unwrap(), saved);
            fs::write(&window, keep).unwrap();
        }
        proposal::resolve(&mut sc.s, preview["preview"].as_str().unwrap(), false).ok();
        sc.view = editor::inspect(&sc.s.current()).unwrap();
        sc.focus = capture_focus(&sc.s, &json!({"revision":sc.s.d.head,"at":clip(&sc.view, sc.selected)["start"].as_f64().unwrap() + 0.4,"clip":sc.selected})).unwrap();
    }

    // The new picture would be hidden under another layer: the timeline readback is right, but
    // the rendered frame is not, so nothing is kept.
    let mut sc = scene(&f, "hidden", &["ARRIVAL", "WINDOW", "LETTER"]);
    let bed = media(&sc.view, &f.bed);
    sc.view = edit(&mut sc.s, &sc.view.clone(), json!({"op":"cutaway","item":bed,"at":8.5,"source":0,"duration":1}));
    sc.focus = capture_focus(&sc.s, &json!({"revision":sc.s.d.head,"at":8.9,"clip":sc.selected})).unwrap();
    let arrival = media(&sc.view, &f.files["ARRIVAL"]);
    { let script = wrong_plan(&sc.view, arrival, sc.selected); plan(&mut sc, BRIEF, script, false) };
    let saved = (sc.s.d.head, editor::inspect(&sc.s.current()).unwrap());
    let (cfg, _) = model(vec![], false);
    agent::run_mode(&mut sc.s, cfg, false).unwrap();
    let feedback = sc.s.d.task.as_ref().unwrap().feedback.clone();
    assert!(feedback.contains("hidden, on the wrong layer"), "{feedback}");
    assert_eq!((sc.s.d.head, editor::inspect(&sc.s.current()).unwrap()), saved);
}

/// Close the project and open it again, as the desktop does when it reopens a project.
fn reopen(sc: Scene) -> Scene {
    let Scene { s, view, selected, neighbour, focus } = sc;
    let dir = s.dir.clone();
    drop(s);
    Scene { s: Session::open(&dir).unwrap(), view, selected, neighbour, focus }
}
