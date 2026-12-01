use crate::{
    editor::{self, Action},
    model::{Config, Model},
    native::{self, Step},
    project::{Session, Task},
};
use anyhow::{bail, ensure, Context, Result};
use schemars::schema_for;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct Milestone {
    operation: String,
    instruction: String,
}
#[derive(Deserialize)]
struct Plan {
    plan: Vec<Milestone>,
}
#[derive(Deserialize)]
struct Review {
    verdict: String,
    finding: String,
    corrections: Vec<Milestone>,
}
fn check_plan(items: &[Milestone], names: &[&str], existing: usize) -> Result<()> {
    ensure!(
        !items.is_empty()
            && existing + items.len() <= 128
            && items.iter().all(|m| names.contains(&m.operation.as_str())
                && !m.instruction.trim().is_empty()
                && m.instruction.len() <= 1500),
        "Invalid edit plan"
    );
    Ok(())
}
fn progress(s: &Session, phase: &str, message: &str) {
    // Lookup notes can be long and are of no use to the interface.
    let mut task = json!(s.d.task);
    if let Some(t) = task.as_object_mut() {
        t.remove("notes");
        t.remove("views");
    }
    println!("{}", json!({"event":message,"phase":phase,"task":task}));
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Reply {
    Edit { action: Action },
    Inspect {
        offset: usize,
    },
    Blocked {
        reason: String,
    },
    /// Look up FilmCraft commands by what they do.
    Search {
        query: String,
    },
    /// Run commands on a throwaway copy to read what they report.
    Query {
        commands: Vec<Step>,
    },
    /// See frames of the cut, or of one media item, before deciding.
    View {
        seconds: Vec<f64>,
        item: Option<u64>,
    },
}
fn note(t: &mut Task, v: Value) {
    t.notes.push(v);
    let extra = t.notes.len().saturating_sub(4);
    t.notes.drain(..extra);
}
/// Times spread across the picture clips of the cut, for showing the model what it looks like.
fn spread(view: &Value, limit: usize) -> Vec<f64> {
    let mut clips: Vec<(f64, f64)> = view["clips"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| crate::finishing::video(c))
        .filter_map(|c| Some((c["start"].as_f64()?, c["end"].as_f64()?)))
        .collect();
    clips.sort_by(|a, b| a.0.total_cmp(&b.0));
    let stride = clips.len().div_ceil(limit.max(1)).max(1);
    clips
        .iter()
        .step_by(stride)
        .take(limit)
        .map(|(a, b)| (a + b) / 2.)
        .collect()
}
/// Frames for the planning and review passes: the cut if there is one, otherwise the sources.
fn survey(s: &Session, view: &Value, limit: usize) -> (Vec<Value>, Vec<String>) {
    let (mut labels, mut images) = (vec![], vec![]);
    let times = spread(view, limit);
    if !times.is_empty() {
        if let Ok(pngs) = native::frames(&s.current(), &times) {
            for (t, png) in times.iter().zip(pngs) {
                labels.push(json!({"image":images.len()+1,"timelineSeconds":t}));
                images.push(png);
            }
        }
        return (labels, images);
    }
    for m in view["media"].as_array().into_iter().flatten() {
        if images.len() + 2 > limit || m["type"] == "Audio" {
            continue;
        }
        let (Some(id), length) = (m["id"].as_u64(), m["duration"].as_f64().unwrap_or(0.)) else {
            continue;
        };
        let times = if length > 0.5 {
            vec![length * 0.25, length * 0.75]
        } else {
            vec![0.]
        };
        if let Ok(pngs) = native::source_frames(&s.current(), id, &times) {
            for (t, png) in times.iter().zip(pngs) {
                labels.push(json!({"image":images.len()+1,"media":id,"name":m["name"],"sourceSeconds":t}));
                images.push(png);
            }
        }
    }
    (labels, images)
}
fn transcript(s: &Session) -> Option<String> {
    let step = Step {
        id: "transcript.inspect".into(),
        params: Default::default(),
    };
    let report = native::query(&s.current(), &[step]).ok()?;
    let paragraphs = &report.first()?["result"]["paragraphs"];
    if paragraphs.as_array()?.is_empty() {
        return None;
    }
    Some(native::brief(
        &[json!({"id":"transcript","result":paragraphs})],
        3000,
    ))
}
pub fn emit(s: &str) {
    println!("{}", json!({"event":s}));
}

const PLANNING: &str = "You are a senior film editor planning work for an assistant who operates the FilmCraft editor for you. Read the brief the way an editor would: decide the story order, the pacing and the finish it asks for, then write the ordered list of concrete operations that produces it. \
RULES. Each milestone is exactly ONE operation on ONE item, written as one short sentence that states every number it needs (seconds, frames, dB, percent, track). Keep the brief's own filenames, wording and timecodes. When the brief leaves a number open, choose what a professional would (for example a 12-frame cross dissolve, music at -18 dB under speech, a 4-second title) and state it. Resolve vague references such as 'the second clip' or 'the interview' to the names in timeline. Refer to timeline clips by name and time, because clip ids change after a cut. \
ORDER. Sequence format first, then assembly, then structural cuts, then speed, audio, transitions, colour, titles and captions, markers last. \
OPERATIONS. PLACE adds a source file or an excerpt of it from the media bin to the timeline. State the source start, duration and timeline position separately. For the first N seconds of a file, use source 0s and duration N in one place step. The beginning of the timeline is timeline 0s. TRIM moves the edge of a clip already on the timeline. SPLIT cuts at a position. MOVE repositions a clip. REMOVE deletes a clip and can close the gap. SPEED, GAIN, TITLE, CAPTION, MARKER, TRANSITION, MASK and FORMAT do what they say. GRADE sets numeric primary colour controls (exposure, contrast, saturation, temperature, tint, shadows, highlights, whites, blacks). LOOK applies a named colour preset. EFFECT applies or animates a video or audio effect. \
NATIVE is for everything else the editor can do, and may run several FilmCraft commands as one step: ripple, roll, slip and slide edits, lift and extract between in and out marks, three-point edits, adding tracks, adjustment layers, nesting, multicamera, scene-cut detection, transcription and text-based cuts, audio ducking and loudness, track mixing, keyframes, labels. possibleCommands lists catalog entries that match this brief. \
EVIDENCE. Read recentEdits so finished work is not repeated. If frames are attached, the frames list says what each image shows; use what you see. If transcript is present, use its words and times. When the brief depends on speech or shot changes that you have not been given, plan the analysis as a native step (transcription or scene detection) and stop there: the review that follows will plan the cuts from its results. Use clarify only for something no available operation or analysis can supply, and say exactly what is missing. \
Return JSON matching this schema: ";
const EDITING: &str = "You operate the FilmCraft editor. Carry out currentMilestone and nothing else. Reply with ONE JSON object. \
Normally that is the action itself: an object whose op equals operation. Use real numeric media ids for place.item and timeline clip ids for other edits, taken from timeline; never invent an id. Times are seconds. For place, at is the timeline position, source is the start within the file and duration is required (copy the media duration for a whole clip). For the first N seconds of a file, use source 0 and duration N. For the beginning of the timeline, use at 0. These zero positions are already specified by the instruction. Default tracks are V1 and A1. Gain needs an audio clip and absolute dB. Trim uses signed frames. \
For op native, commands run in order as one step, and the playhead, selection and in/out marks carry from one command to the next. Use command ids and parameter names exactly as given in commands. Where a parameter is described as ticks, write seconds as a string such as \"12.5s\"; prefer frame or seconds parameters when the command offers them. File, import and export commands are not available. \
If you lack something, reply with a request instead and you will be asked again with the answer in notes: {\"kind\":\"search\",\"query\":\"what you want to do\"} lists matching FilmCraft commands; {\"kind\":\"query\",\"commands\":[{\"id\":\"...\",\"params\":{}}]} runs commands on a throwaway copy and returns what they report (use it to read transcripts, bins or mixer state; nothing is saved); {\"kind\":\"view\",\"seconds\":[1.5]} shows you frames of the cut at those times, or of one media item when item is given (only when canSeeFrames is true); {\"kind\":\"inspect\",\"offset\":16} shows the next page of long timeline lists; {\"kind\":\"blocked\",\"reason\":\"...\"} stops and asks the user. Ask only for what this step needs, then act. \
editorFeedback is what went wrong on the last attempt: fix exactly that. Return JSON matching this schema: ";
fn object(fields: Value, required: Value) -> Value {
    json!({"type":"object","properties":fields,"required":required,"additionalProperties":false})
}
fn kind(v: &Value) -> Option<&str> {
    v.pointer("/properties/op/enum/0")
        .or_else(|| v.pointer("/properties/op/const"))
        .and_then(Value::as_str)
}
pub fn run(s: &mut Session, c: Config) -> Result<()> {
    run_mode(s, c, false)
}
pub fn run_mode(s: &mut Session, c: Config, plan_only: bool) -> Result<()> {
    ensure!(s.d.task.is_some(), "No brief to resume");
    emit("Connecting to the model");
    let model = Model::connect(c, &s.dir)?;
    let schema = serde_json::to_value(schema_for!(Action))?;
    let variants = schema["oneOf"]
        .as_array()
        .context("Missing action schemas")?;
    let mut names = variants.iter().filter_map(kind).collect::<Vec<_>>();
    names.push("clarify");
    let milestone = object(
        json!({"operation":{"enum":names},"instruction":{"type":"string","minLength":1,"maxLength":480}}),
        json!(["operation", "instruction"]),
    );
    let plan_schema = object(
        json!({"plan":{"type":"array","items":&milestone}}),
        json!(["plan"]),
    );
    let review_schema = object(
        json!({"verdict":{"enum":["pass","revise","input"]},"finding":{"type":"string","minLength":1,"maxLength":600},
               "corrections":{"type":"array","items":milestone}}),
        json!(["verdict", "finding", "corrections"]),
    );
    let step_schema = object(
        json!({"id":{"type":"string","minLength":3},"params":{"type":"object"}}),
        json!(["id"]),
    );
    let mut tools = vec![
        object(
            json!({"kind":{"const":"inspect"},"offset":{"type":"integer","minimum":0}}),
            json!(["kind", "offset"]),
        ),
        object(
            json!({"kind":{"const":"blocked"},"reason":{"type":"string","minLength":1}}),
            json!(["kind", "reason"]),
        ),
        object(
            json!({"kind":{"const":"search"},"query":{"type":"string","minLength":2}}),
            json!(["kind", "query"]),
        ),
        object(
            json!({"kind":{"const":"query"},"commands":{"type":"array","minItems":1,"maxItems":8,"items":step_schema}}),
            json!(["kind", "commands"]),
        ),
    ];
    if model.vision {
        tools.push(object(
            json!({"kind":{"const":"view"},"seconds":{"type":"array","minItems":1,"maxItems":6,"items":{"type":"number","minimum":0}},"item":{"type":"integer"}}),
            json!(["kind", "seconds"]),
        ));
    }
    let mut failures = 0;
    let mut view = editor::inspect(&s.current())?;
    loop {
        if s.dir.join("pause.request").exists() {
            emit("Paused at a checkpoint");
            return Ok(());
        }
        let task = s.d.task.as_ref().context("No active brief")?.clone();
        let mut window = view.clone();
        window.as_object_mut().map(|w| w.remove("digest"));
        let mut images: Vec<String> = vec![];
        let mut max_count = 0;
        for k in ["media", "clips", "markers", "captions", "transitions"] {
            let list = view[k].as_array().context("Invalid timeline")?;
            max_count = max_count.max(list.len());
            window[format!("{k}Count")] = json!(list.len());
            let query = task
                .plan
                .get(task.stage)
                .unwrap_or(&task.brief)
                .to_lowercase();
            let mut ranked = list.iter().collect::<Vec<_>>();
            ranked.sort_by_key(|r| {
                !r["name"]
                    .as_str()
                    .is_some_and(|n| !n.is_empty() && query.contains(&n.to_lowercase()))
            });
            window[k] = json!(ranked
                .into_iter()
                .skip(task.offset)
                .take(16)
                .collect::<Vec<_>>());
        }
        if let Some(rows) = window["clips"].as_array_mut() {
            for row in rows {
                row["effects"] = json!(row["effects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| e["effect"].clone())
                    .collect::<Vec<_>>());
            }
        }
        let recent = &task.steps[task.steps.len().saturating_sub(12)..];
        let current = task.plan.get(task.stage);
        let operation = task.operations.get(task.stage).map(String::as_str);
        let previous =
            s.d.archive
                .iter()
                .rev()
                .take(2)
                .map(|t| json!({"brief":t["task"]["brief"],"result":t["result"]}))
                .collect::<Vec<_>>();
        let mut context = json!({"brief":task.brief,"priorBriefs":previous,"currentMilestone":current,"operation":operation,"timeline":window,"offset":task.offset,"recentEdits":recent,"editorFeedback":task.feedback});
        if operation == Some("clarify") {
            let reason = current.context("Missing clarification")?.clone();
            s.d.task.as_mut().unwrap().feedback = reason.clone();
            s.save()?;
            emit(&format!("Needs input: {reason}"));
            return Ok(());
        }
        let (prompt, shape) = if task.reviewing {
            progress(
                s,
                "Review",
                "Checking the saved cut against the editing brief",
            );
            context["verifiedPlan"] = json!(task.plan);
            if let Some(text) = transcript(s) {
                context["transcript"] = json!(text);
            }
            if model.vision {
                let (labels, pngs) = survey(s, &view, 8);
                context["frames"] = json!(labels);
                images = pngs;
            }
            context["previousReviews"] =
                json!(task.reviews.iter().rev().take(3).collect::<Vec<_>>());
            ("You are the senior editor checking the assistant's cut. Compare the entire original brief with the inspected timeline, the verified edits, and any attached frames and transcript. Check each request in the brief in turn: is the right material there, in the right order, at the right length, with the requested sound, colour, text and transitions. Identify concrete omissions or conflicts. If an analysis step (transcription or scene detection) has produced results that the brief's cuts still depend on, answer revise and supply those cuts now. Pass only when the evidence supports the brief. Do not request extra creative changes. For revise, supply only the missing or corrective atomic operations, each with every number it needs. For pass or input, corrections must be empty. Use input only if a decision needs picture or dialogue evidence you were not given. State the evidence or the missing information in finding. Match schema: ", review_schema.clone())
        } else if let Some(op) = operation {
            progress(
                s,
                "Edit",
                &format!("Preparing step {} of {}", task.stage + 1, task.plan.len()),
            );
            context.as_object_mut().unwrap().remove("brief");
            context.as_object_mut().unwrap().remove("priorBriefs");
            context["canSeeFrames"] = json!(model.vision);
            if !task.notes.is_empty() {
                context["notes"] = json!(task.notes);
            }
            if op == "native" {
                context["commands"] =
                    json!(native::search(current.map(String::as_str).unwrap_or(""), 16)?);
            }
            let pending = std::mem::take(&mut s.d.task.as_mut().unwrap().views);
            let mut shown = vec![];
            for request in &pending {
                let times: Vec<f64> = request["seconds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_f64)
                    .collect();
                let pngs = match request["item"].as_u64() {
                    Some(item) => native::source_frames(&s.current(), item, &times),
                    None => native::frames(&s.current(), &times),
                };
                match pngs {
                    Ok(pngs) => {
                        for (t, png) in times.iter().zip(pngs) {
                            shown.push(json!({"image":images.len()+1,"media":request["item"],"seconds":t}));
                            images.push(png);
                        }
                    }
                    Err(e) => shown.push(json!({"unavailable":format!("{e:#}")})),
                }
            }
            if !shown.is_empty() {
                context["frames"] = json!(shown);
            }
            if matches!(op, "look" | "effect" | "grade" | "transition") {
                let lib = crate::finishing::catalog()?;
                let words = current.map(|m| m.to_lowercase()).unwrap_or_default();
                if op == "look" {
                    context["looks"] = json!(lib["looks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|l| &l["name"])
                        .collect::<Vec<_>>());
                } else if op == "grade" {
                    context["grading_controls"] = json!({"temperature":[-100,100],"tint":[-100,100],"exposure":[-5,5],"contrast":[-100,100],"shadows":[-100,100],"highlights":[-100,100],"saturation":[0,200],"whites":[-100,100],"blacks":[-100,100]});
                } else {
                    let mut effects = lib["effects"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|e| {
                            e["kind"].as_str().unwrap_or("").ends_with("Transition")
                                == (op == "transition")
                        })
                        .collect::<Vec<_>>();
                    effects.sort_by_key(|e| {
                        std::cmp::Reverse(
                            e["name"]
                                .as_str()
                                .unwrap_or("")
                                .to_lowercase()
                                .split_whitespace()
                                .filter(|w| words.contains(w))
                                .count(),
                        )
                    });
                    context["effectLibrary"] = json!(effects
                        .iter()
                        .take(14)
                        .map(
                            |e| json!({"effect":e["id"],"name":e["name"],"parameters":e["params"]})
                        )
                        .collect::<Vec<_>>());
                }
            }
            let variant = variants
                .iter()
                .find(|v| kind(v) == Some(op))
                .context("Unknown planned operation")?;
            let mut choices = vec![variant.clone()];
            choices.extend(tools.iter().cloned());
            let mut shape = json!({ "anyOf": choices });
            if let Some(defs) = schema.get("definitions") {
                shape["definitions"] = defs.clone();
            }
            (EDITING, shape)
        } else {
            progress(
                s,
                "Plan",
                "Planning the remaining edits from the brief and timeline",
            );
            context["possibleCommands"] = json!(native::search(&task.brief, 24)?
                .iter()
                .map(|c| json!({"id":c["id"],"does":c["label"]}))
                .collect::<Vec<_>>());
            if let Some(text) = transcript(s) {
                context["transcript"] = json!(text);
            }
            if model.vision {
                let (labels, pngs) = survey(s, &view, 8);
                context["frames"] = json!(labels);
                images = pngs;
            }
            (PLANNING, plan_schema.clone())
        };
        let example = if operation.is_none() && !task.reviewing {
            r#" One valid example is {"plan":[{"instruction":"Place interview.mov from source 0s for 4s at timeline 0s","operation":"place"},{"instruction":"Slip the interview.mov clip at 0s eight frames later","operation":"native"}]}. Write each instruction as a single short sentence."#
        } else if task.reviewing {
            r#" Example for a satisfied brief: {"corrections":[],"finding":"The requested marker is present at 1s.","verdict":"pass"}."#
        } else if operation == Some("native") {
            r#" Example: {"op":"native","commands":[{"id":"timeline.slip","params":{"clip":12,"deltaFrames":-8}}]}."#
        } else {
            ""
        };
        let answer = model.ask(
            &format!("{prompt}{shape}.{example}"),
            &context,
            shape,
            &images,
        );
        if s.dir.join("pause.request").exists() {
            emit("Paused before applying the reply");
            return Ok(());
        }
        let apply = || -> Result<bool> {
            let value = answer?;
            if task.reviewing {
                let review: Review = serde_json::from_value(value)?;
                ensure!(
                    !review.finding.trim().is_empty(),
                    "Review must explain its finding"
                );
                if review.verdict == "revise" {
                    check_plan(&review.corrections, &names, task.plan.len())?;
                } else {
                    ensure!(
                        matches!(review.verdict.as_str(), "input" | "pass")
                            && review.corrections.is_empty(),
                        "Invalid review verdict"
                    );
                }
                let t = s.d.task.as_mut().unwrap();
                t.reviews.push(
                    json!({"verdict":review.verdict,"finding":review.finding,"revision":s.d.head}),
                );
                emit(&review.finding);
                if review.verdict == "pass" {
                    s.finish("Completed")?;
                    return Ok(true);
                }
                t.feedback = review.finding;
                if review.verdict == "input" || t.repair_passes >= 3 {
                    if review.verdict == "revise" {
                        t.feedback = format!(
                            "Three correction passes completed. Add direction to continue. {}",
                            t.feedback
                        );
                    }
                    s.save()?;
                    return Ok(true);
                }
                t.repair_passes += 1;
                t.reviewing = false;
                for m in review.corrections {
                    t.operations.push(m.operation);
                    t.plan.push(m.instruction);
                }
                s.save()?;
                progress(s, "Refine", "Added corrective steps from the review");
                return Ok(false);
            }
            if operation.is_none() {
                let p: Plan = serde_json::from_value(value)?;
                check_plan(&p.plan, &names, task.plan.len())?;
                if view["clips"].as_array().is_some_and(Vec::is_empty) {
                    ensure!(!matches!(p.plan[0].operation.as_str(),"trim"|"move"|"remove"|"split"|"gain"|"speed"|"transition"),"The timeline is empty. Use place to add a source excerpt, or clarify if the edit requires a missing timeline clip.");
                }
                let t = s.d.task.as_mut().unwrap();
                for m in p.plan {
                    t.operations.push(m.operation);
                    t.plan.push(m.instruction);
                    emit(&format!("{}. {}", t.plan.len(), t.plan.last().unwrap()));
                }
                t.feedback.clear();
                s.save()?;
                progress(s, "Plan", "Edit plan saved");
                return Ok(plan_only);
            }
            ensure!(
                value.get("op").is_some() || value["kind"] == "blocked" || task.probes < 8,
                "Enough lookups for this step. Reply with the action now, or with blocked."
            );
            let reply = if value.get("op").is_some() {
                Reply::Edit {
                    action: serde_json::from_value(value)?,
                }
            } else {
                serde_json::from_value::<Reply>(value)?
            };
            match reply {
                Reply::Blocked { reason } => {
                    s.d.task.as_mut().unwrap().feedback = reason.clone();
                    s.save()?;
                    emit(&format!("Needs input: {reason}"));
                    Ok(true)
                }
                Reply::Inspect { offset } => {
                    ensure!(
                        offset < max_count && offset != task.offset,
                        "Choose a different valid page offset"
                    );
                    let t = s.d.task.as_mut().unwrap();
                    t.offset = offset;
                    t.probes += 1;
                    s.save()?;
                    Ok(false)
                }
                Reply::Search { query } => {
                    progress(s, "Research", &format!("Looking up editor commands: {query}"));
                    let found = native::search(&query, 16)?;
                    let t = s.d.task.as_mut().unwrap();
                    note(t, json!({"search":query,"commands":found}));
                    t.probes += 1;
                    t.feedback.clear();
                    s.save()?;
                    Ok(false)
                }
                Reply::Query { commands } => {
                    progress(s, "Research", "Reading from the project");
                    let report = native::query(&s.current(), &commands)?;
                    let t = s.d.task.as_mut().unwrap();
                    note(
                        t,
                        json!({"query":commands,"results":native::brief(&report, 3000)}),
                    );
                    t.probes += 1;
                    t.feedback.clear();
                    s.save()?;
                    Ok(false)
                }
                Reply::View { seconds, item } => {
                    ensure!(
                        model.vision,
                        "This model cannot see frames. Work from the timeline numbers or a query."
                    );
                    native::check_view(&seconds)?;
                    progress(s, "Research", "Looking at frames");
                    let t = s.d.task.as_mut().unwrap();
                    t.views = vec![json!({"seconds":seconds,"item":item})];
                    t.probes += 1;
                    t.feedback.clear();
                    s.save()?;
                    Ok(false)
                }
                Reply::Edit { action } => {
                    ensure!(
                        json!(action)["op"].as_str() == operation,
                        "Action type differs from the planned operation"
                    );
                    let commands = editor::commands(&action, &view)?;
                    let label = current.context("Missing milestone")?;
                    progress(s, "Verify", "Applying edit and checking FilmCraft readback");
                    view = s.edit(&commands, label, Some(&action), Some(&view))?;
                    progress(s, "Verify", &format!("Verified: {label}"));
                    Ok(false)
                }
            }
        };
        match apply() {
            Ok(true) => return Ok(()),
            Ok(false) => failures = 0,
            Err(e) => {
                failures += 1;
                let msg = format!("{e:#}");
                s.d.task.as_mut().context("Could not commit task")?.feedback = msg.clone();
                s.save()?;
                if failures >= 3 {
                    bail!("Paused after three unsuccessful attempts. {msg}")
                }
                emit(&format!("Retrying with editor feedback: {msg}"));
            }
        }
    }
}
