//! Agent control of DaVinci Resolve through the bridge script that runs inside Resolve
//! (Workspace > Scripts > Rillframe Bridge). The free version of Resolve does not accept
//! outside scripting connections, so requests travel through a shared folder instead.
use crate::{
    agent::emit,
    editor::Edge,
    model::{Config, Model},
    project::uid,
};
use anyhow::{bail, ensure, Context, Result};
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub fn dir() -> PathBuf {
    if let Some(p) = env::var_os("CUTLINE_RESOLVE_DIR") {
        return PathBuf::from(p);
    }
    let base = match env::var_os("LOCALAPPDATA") {
        Some(local) => PathBuf::from(local),
        None => env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".local/share")),
    };
    base.join("Cutline").join("Resolve")
}
fn heartbeat_age() -> Option<f64> {
    let beat: Value =
        serde_json::from_str(&fs::read_to_string(dir().join("bridge.json")).ok()?).ok()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs_f64();
    Some(now - beat["time"].as_f64()?)
}
pub fn alive() -> bool {
    heartbeat_age().is_some_and(|age| age < 5.)
}

/// Send operations to Resolve and wait for what each one reported.
pub fn call(ops: &[Value]) -> Result<Vec<Value>> {
    ensure!(
        alive(),
        "Resolve is not listening. In DaVinci Resolve choose Workspace → Scripts → Rillframe Bridge, then try again."
    );
    let (id, root) = (uid(), dir());
    let reply = root.join("replies").join(format!("{id}.json"));
    let mut request = tempfile::NamedTempFile::new_in(&root)?;
    request.write_all(json!({"id":id,"ops":ops}).to_string().as_bytes())?;
    request.persist(root.join("requests").join(format!("{id}.json")))?;
    let started = Instant::now();
    let answer: Value = loop {
        if let Ok(text) = fs::read_to_string(&reply) {
            if let Ok(v) = serde_json::from_str(&text) {
                let _ = fs::remove_file(&reply);
                break v;
            }
        }
        ensure!(
            heartbeat_age().is_some_and(|age| age < 600.) && started.elapsed().as_secs() < 900,
            "Resolve stopped answering. Start Rillframe Bridge again from Workspace → Scripts."
        );
        thread::sleep(Duration::from_millis(40));
    };
    if answer["ok"] != true {
        let done = answer["failed"].as_u64().unwrap_or(0);
        bail!(
            "Resolve, operation {}: {}{}",
            done + 1,
            answer["error"].as_str().unwrap_or("failed"),
            if done > 0 {
                format!(" The {done} operation(s) before it were applied.")
            } else {
                String::new()
            }
        );
    }
    Ok(answer["results"].as_array().cloned().unwrap_or_default())
}
pub fn inspect() -> Result<Value> {
    call(&[json!({"op":"inspect"})])?
        .into_iter()
        .next()
        .context("Resolve returned no timeline")
}

/// What the agent may ask Resolve to do. None of these carries a file location.
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    NewTimeline {
        name: String,
    },
    Place {
        media: String,
        at: f64,
        source: Option<f64>,
        duration: Option<f64>,
        track: Option<String>,
        audio: Option<bool>,
    },
    Remove {
        clip: String,
        ripple: Option<bool>,
    },
    Trim {
        clip: String,
        edge: Edge,
        seconds: f64,
    },
    Split {
        at: f64,
        clip: Option<String>,
    },
    Move {
        clip: String,
        at: f64,
        track: Option<String>,
    },
    Marker {
        at: f64,
        text: String,
        color: Option<String>,
        note: Option<String>,
    },
    RemoveMarker {
        at: f64,
    },
    Property {
        clip: String,
        name: String,
        value: Value,
    },
    Cdl {
        clip: String,
        slope: Option<[f64; 3]>,
        offset: Option<[f64; 3]>,
        power: Option<[f64; 3]>,
        saturation: Option<f64>,
        node: Option<u8>,
    },
    ClipColor {
        clip: String,
        color: String,
    },
    AddTrack {
        kind: String,
    },
    Track {
        track: String,
        enabled: Option<bool>,
        locked: Option<bool>,
        name: Option<String>,
    },
    Title {
        at: f64,
        text: String,
    },
    DetectCuts {},
    Page {
        name: String,
    },
}
fn wire(ops: &[Op]) -> Vec<Value> {
    ops.iter()
        .map(|op| {
            let mut v = json!(op);
            if let Some(map) = v.as_object_mut() {
                map.retain(|_, field| !field.is_null());
            }
            v
        })
        .collect()
}
/// Run validated operations for the interface or a script, outside an agent run.
pub fn apply(ops: Vec<Op>) -> Result<Value> {
    ensure!(
        !ops.is_empty() && ops.len() <= 24,
        "Send between 1 and 24 operations"
    );
    let results = call(&wire(&ops))?;
    Ok(json!({"results":results,"timeline":inspect()?}))
}

const ABILITIES: &str = "OPERATIONS (times are seconds from the start of the timeline; clip ids and media ids are the strings in the timeline given to you): \
new_timeline{name} creates and opens an empty timeline. \
place{media,at,source,duration,track,audio} puts a media-pool clip, or an excerpt starting at source seconds for duration seconds, on a track (default V1 with its sound on A1) at timeline position at; the place must be free. \
remove{clip,ripple} deletes a clip and, with ripple true, closes the gap. \
trim{clip,edge,seconds} moves the in or out edge by a signed number of seconds (in +1 removes the first second; out -1 removes the last second). \
split{at,clip} cuts one clip, or every clip crossing that time when clip is omitted. \
move{clip,at,track} moves a clip to a new start and optionally another track. \
marker{at,text,color,note} and remove_marker{at}. \
property{clip,name,value} sets a transform or composite property: Pan, Tilt, ZoomX, ZoomY, RotationAngle, FlipX, FlipY, CropLeft, CropRight, CropTop, CropBottom, Opacity, CompositeMode. \
cdl{clip,slope,offset,power,saturation} sets a primary colour correction: slope, offset and power are [red,green,blue] (neutral is slope 1, offset 0, power 1) and saturation is 1 for unchanged. \
clip_color{clip,color}, add_track{kind}, track{track,enabled,locked,name}, title{at,text} inserts a Text+ title, detect_cuts{} cuts the timeline at detected shot changes, page{name} switches Resolve's page. \
LIMITS. Trim, split and move replace the clip with new pieces cut from its source, so clip ids change afterwards and any grade or effect on that clip is lost: do structural cuts before colour and transforms. There are no transitions, speed changes, audio levels or keyframes through this route, and nothing here can be undone by you. ";

fn object(fields: Value, required: Value) -> Value {
    json!({"type":"object","properties":fields,"required":required,"additionalProperties":false})
}
#[derive(Deserialize)]
struct Plan {
    plan: Vec<String>,
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Reply {
    Ops { ops: Vec<Op> },
    Blocked { reason: String },
}
#[derive(Deserialize)]
struct Review {
    verdict: String,
    finding: String,
    corrections: Vec<String>,
}
fn trimmed(view: &Value) -> Value {
    let mut v = view.clone();
    for (key, limit) in [("clips", 80), ("media", 60), ("markers", 60)] {
        if let Some(rows) = v[key].as_array_mut() {
            let total = rows.len();
            rows.truncate(limit);
            v[format!("{key}Count")] = json!(total);
        }
    }
    v
}

/// Plan a brief, carry it out in the open Resolve project step by step, then review it.
pub fn run(session: &Path, c: Config, brief: &str) -> Result<Value> {
    ensure!(!brief.trim().is_empty(), "Enter an editing brief");
    emit("Connecting to Resolve");
    let mut view = inspect()?;
    emit("Connecting to the model");
    let model = Model::connect(c, session)?;
    let op_schema = serde_json::to_value(schema_for!(Op))?;
    let mut ops_schema = json!({"anyOf":[
        object(json!({"ops":{"type":"array","minItems":1,"maxItems":12,"items":{"oneOf":op_schema["oneOf"]}}}), json!(["ops"])),
        object(json!({"reason":{"type":"string","minLength":1}}), json!(["reason"])),
    ]});
    if let Some(defs) = op_schema.get("definitions") {
        ops_schema["definitions"] = defs.clone();
    }
    let lines = json!({"type":"array","items":{"type":"string","minLength":1,"maxLength":480}});
    let plan_schema = object(json!({ "plan": lines }), json!(["plan"]));
    let review_schema = object(
        json!({"verdict":{"enum":["pass","revise","input"]},"finding":{"type":"string","minLength":1},"corrections":lines}),
        json!(["verdict", "finding", "corrections"]),
    );
    let finish = |result: &str, finding: &str, steps: &[Value], view: &Value| -> Result<Value> {
        let summary = json!({"brief":brief,"result":result,"finding":finding,"steps":steps,"timeline":view});
        let logs = session.join("resolve-runs");
        fs::create_dir_all(&logs)?;
        fs::write(
            logs.join(format!("{}.json", uid())),
            serde_json::to_vec(&summary)?,
        )?;
        emit(&format!("{result}: {finding}"));
        Ok(summary)
    };

    emit("Planning the edit for Resolve");
    let plan: Plan = serde_json::from_value(model.ask(
        &format!("You are a senior film editor planning work for an assistant who operates DaVinci Resolve for you. Read the brief the way an editor would and write the ordered list of concrete steps that produces it in the open Resolve project. Each step is one short sentence naming the clip or media and every number it needs; choose professional defaults where the brief leaves one open and state them. Resolve vague references to the names in timeline. Plan only what the operations below can do; if the brief needs something they cannot do, leave that part out and the review will report it. If there is no timeline, the first step creates one. {ABILITIES}Return JSON matching this schema: {plan_schema}. Example: {{\"plan\":[\"Place the first 4 seconds of beach.mp4 on V1 at 0s\",\"Add a marker named Start at 0s\"]}}"),
        &json!({"brief":brief,"timeline":trimmed(&view)}),
        plan_schema.clone(),
        &[],
    )?)
    .context("Invalid plan")?;
    ensure!(
        !plan.plan.is_empty() && plan.plan.len() <= 60,
        "The plan must have between 1 and 60 steps"
    );
    let mut queue: VecDeque<String> = plan.plan.into();
    for (i, step) in queue.iter().enumerate() {
        emit(&format!("{}. {step}", i + 1));
    }
    let mut steps: Vec<Value> = vec![];
    let mut passes = 0;
    loop {
        while let Some(instruction) = queue.pop_front() {
            if session.join("pause.request").exists() {
                return finish("Paused", "Stopped at your request.", &steps, &view);
            }
            emit(&format!("Working in Resolve: {instruction}"));
            let (mut feedback, mut attempts) = (String::new(), 0);
            loop {
                let recent = &steps[steps.len().saturating_sub(8)..];
                let answer = model
                    .ask(
                        &format!("You operate DaVinci Resolve. Carry out currentStep and nothing else, using ids exactly as they appear in timeline. Reply with ONE JSON object: {{\"ops\":[...]}} listing the operations in order, or {{\"reason\":\"...\"}} if the step cannot be done with these operations. If resolveFeedback is present it says what went wrong last time and the timeline shows the state now: fix exactly that and do not repeat operations that were already applied. {ABILITIES}Return JSON matching this schema: {ops_schema}"),
                        &json!({"currentStep":instruction,"timeline":trimmed(&view),"recentSteps":recent,"resolveFeedback":feedback}),
                        ops_schema.clone(),
                        &[],
                    )
                    .and_then(|v| serde_json::from_value::<Reply>(v).context("Invalid reply"));
                let outcome = match answer {
                    Ok(Reply::Blocked { reason }) => {
                        return finish("Needs input", &reason, &steps, &view)
                    }
                    Ok(Reply::Ops { ops }) if ops.is_empty() || ops.len() > 12 => {
                        Err(anyhow::anyhow!("Use between 1 and 12 operations"))
                    }
                    Ok(Reply::Ops { ops }) => call(&wire(&ops)).map(|results| (ops, results)),
                    Err(e) => Err(e),
                };
                let before = view.clone();
                // A failed batch may still have applied its first operations.
                view = inspect()?;
                match outcome {
                    Ok((ops, results))
                        if view != before
                            || ops.iter().all(|o| matches!(o, Op::Page { .. } | Op::Track { .. } | Op::Cdl { .. } | Op::Property { .. } | Op::ClipColor { .. } | Op::Title { .. })) =>
                    {
                        emit(&format!("Done in Resolve: {instruction}"));
                        steps.push(json!({"step":instruction,"ops":ops,"results":results}));
                        break;
                    }
                    Ok(_) => feedback = "Resolve reported success but the timeline did not change.".into(),
                    Err(e) => feedback = format!("{e:#}"),
                }
                attempts += 1;
                if attempts >= 3 {
                    return finish("Stopped", &feedback, &steps, &view);
                }
                emit(&format!("Retrying with Resolve's feedback: {feedback}"));
            }
        }
        emit("Checking the Resolve timeline against the brief");
        let review: Review = serde_json::from_value(model.ask(
            &format!("You are the senior editor checking the assistant's work in DaVinci Resolve. Compare the entire brief with the timeline and the completed steps, request by request. Answer pass when the timeline supports the brief. Answer revise with only the missing or corrective steps, each one sentence with every number it needs. Answer input when something the brief asks for cannot be done with these operations or needs a decision from the user, and say exactly what. For pass or input, corrections must be empty. {ABILITIES}Return JSON matching this schema: {review_schema}"),
            &json!({"brief":brief,"timeline":trimmed(&view),"completedSteps":steps}),
            review_schema.clone(),
            &[],
        )?)
        .context("Invalid review")?;
        match review.verdict.as_str() {
            "pass" => return finish("Completed", &review.finding, &steps, &view),
            "revise" if passes < 2 && !review.corrections.is_empty() => {
                passes += 1;
                emit(&format!("Review: {}", review.finding));
                queue.extend(review.corrections.into_iter().take(20));
            }
            _ => return finish("Needs input", &review.finding, &steps, &view),
        }
    }
}
