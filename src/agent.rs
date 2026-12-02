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
    #[serde(default)]
    shot: Option<Value>,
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
// Describe placement semantics explicitly in the planning vocabulary. Stored
// operations and the executable Action schema stay compatible with old sessions.
fn plan_name(op: &str) -> &str {
    match op {
        "place" => "place_with_source_audio",
        "cutaway" => "overlay_picture_keep_audio",
        "replace_picture" => "replace_picture_keep_timing_and_audio",
        _ => op,
    }
}
fn normalize_plan(items: &mut [Milestone], names: &[&str]) {
    for item in items {
        if let Some(op) = names.iter().find(|op| plan_name(op) == item.operation) {
            item.operation = (*op).to_owned();
        }
    }
}
/// What happened to one milestone when its shot was bound.
enum Bound {
    Shot(Action, Value),
    Ask(String, Vec<Value>),
}
/// Picture steps: the engine resolves destination and interval from the brief and the editor
/// state, and checks the model's proposed source by reading it. Nothing else decides the shot.
#[allow(clippy::too_many_arguments)]
fn bind_picture(
    s: &Session,
    view: &Value,
    model: Option<&Model>,
    task: &Task,
    op: &str,
    shot: &Value,
    nominee: Option<u64>,
    excerpts: &[crate::footage::Excerpt],
    tried: &mut Vec<Value>,
) -> Result<Bound> {
    use crate::shots;
    let terms = shots::terms(&task.brief);
    let focus = crate::project::focus_context(&task.focus, view);
    let req = match shots::request(op, &terms, &focus, view, shot) {
        shots::Resolved::Ask(q) => return Ok(Bound::Ask(q, vec![])),
        shots::Resolved::Ready(r) => r,
    };
    for n in &req.notes {
        emit(n);
    }
    // Sources whose logged descriptions mention the text are read first; they prove nothing.
    let hints: Vec<u64> = excerpts
        .iter()
        .filter(|e| req.words.iter().any(|w| crate::shots::shows(&e.picture, w)))
        .map(|e| e.item)
        .collect();
    let mut looker = match crate::shots::Reader::find(model) {
        Some(r) if !req.words.is_empty() => Some(shots::Looker::new(&s.current(), r)?),
        _ => None,
    };
    Ok(match shots::choose(s, view, looker.as_mut(), &req, nominee, &hints, &task.brief, tried)? {
        shots::Outcome::Bound { action, binding } => Bound::Shot(action, binding),
        shots::Outcome::Ask { question, frames } => Bound::Ask(question, frames),
    })
}
/// The source a model proposed for a shot, however it phrased it.
fn proposed_item(shot: &Value, choices: &[crate::footage::Choice]) -> Option<u64> {
    let by_label = shot.get("choice").and_then(|c| choices.iter().find(|x| *c == x.label)).map(|c| c.item);
    by_label.or_else(|| shot.get("item").and_then(Value::as_u64))
}
#[allow(clippy::too_many_arguments)]
fn bind_shots(
    s: &Session,
    items: &mut Vec<Milestone>,
    view: &Value,
    choices: &[crate::footage::Choice],
    model: Option<&Model>,
    task: &Task,
    excerpts: &[crate::footage::Excerpt],
    tried: &mut Vec<Value>,
) -> Result<(Vec<Option<Action>>, Vec<Value>, Value)> {
    let (mut actions, mut bindings, mut question) = (vec![], vec![], Value::Null);
    for index in 0..items.len() {
        let m = &items[index];
        if matches!(m.operation.as_str(), "cutaway" | "replace_picture") {
            let shot = m.shot.clone().unwrap_or(Value::Null);
            let nominee = proposed_item(&shot, choices);
            if nominee.is_none() && !shot.is_null() {
                emit("The model proposed no source this project has; every source is checked instead");
            }
            match bind_picture(s, view, model, task, &m.operation.clone(), &shot, nominee, excerpts, tried)? {
                Bound::Shot(action, binding) => {
                    actions.push(Some(action));
                    bindings.push(binding);
                }
                Bound::Ask(q, frames) => {
                    // The step cannot be bound: the plan stops here with the question instead.
                    items.truncate(index);
                    items.push(Milestone { operation: "clarify".into(), instruction: q.clone(), shot: None });
                    actions.push(None);
                    bindings.push(Value::Null);
                    question = json!({"text":q,"frames":frames});
                    break;
                }
            }
            continue;
        }
        if m.operation != "place_dialogue" {
            actions.push(None);
            bindings.push(Value::Null);
            continue;
        }
        let spec = m.shot.clone().context("A dialogue choice must name its excerpt and destination")?;
        let label = spec.get("choice").context("Select a source choice from the displayed candidates")?;
        let chosen = choices.iter().find(|c| *label == c.label).context("Unknown source choice")?;
        ensure!(chosen.dialogue, "Select a transcript excerpt for this dialogue edit");
        let (start, end) = chosen.range.context("Missing dialogue timecodes")?;
        let at = spec.get("at").and_then(Value::as_f64).context("Missing dialogue destination")?;
        let action = Action::Place { item: chosen.item, source: Some(start), duration: end - start, at, track: Some("V1".into()), insert: None };
        editor::commands(&action, view)?;
        actions.push(Some(action));
        bindings.push(Value::Null);
    }
    Ok((actions, bindings, question))
}
fn append_plan(
    task: &mut crate::project::Task,
    items: Vec<Milestone>,
    (bindings, frozen, question): (Vec<Option<Action>>, Vec<Value>, Value),
    excerpts: &[crate::footage::Excerpt],
    view: &Value,
) {
    task.shots.resize(task.plan.len(), None);
    task.shot_evidence.resize(task.plan.len(), Value::Null);
    task.bindings.resize(task.plan.len(), Value::Null);
    task.bindings.extend(frozen);
    task.question = question;
    for (milestone, binding) in items.into_iter().zip(bindings) {
        let evidence = binding
            .as_ref()
            .map(|a| json!(crate::footage::supporting(excerpts, a, view)))
            .unwrap_or(Value::Null);
        task.shots.push(binding);
        task.shot_evidence.push(evidence);
        task.operations
            .push(if milestone.operation == "place_dialogue" {
                "place".to_owned()
            } else {
                milestone.operation
            });
        task.plan.push(milestone.instruction);
        emit(&format!(
            "{}. {}",
            task.plan.len(),
            task.plan.last().unwrap()
        ));
    }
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
fn progress_line(s: &str) {
    emit(s)
}
pub fn emit(s: &str) {
    println!("{}", json!({"event":s}));
}

const PLANNING: &str = "You are a senior film editor planning work for an assistant who operates the FilmCraft editor for you. Read the brief the way an editor would: decide the story order, the pacing and the finish it asks for, then write the ordered list of concrete operations that produces it. \
RULES. Each milestone is exactly ONE operation on ONE item, written as one short sentence that states every number it needs (seconds, frames, dB, percent, track). Keep the brief's own filenames, wording and timecodes. When the brief leaves a number open, choose what a professional would (for example a 12-frame cross dissolve, music at -18 dB under speech, a 4-second title) and state it. Resolve vague references such as 'the second clip' or 'the interview' to the names in timeline. Refer to timeline clips by name and time, because clip ids change after a cut. \
ORDER. Sequence format first, then assembly, then structural cuts, then speed, audio, transitions, colour, titles and captions, markers last. \
OPERATIONS. PLACE adds a source file or an excerpt of it from the media bin to the timeline. State the source start, duration and timeline position separately. For the first N seconds of a file, use source 0s and duration N in one place step. The beginning of the timeline is timeline 0s. TRIM moves the edge of a clip already on the timeline. SPLIT cuts at a position. MOVE repositions a clip. REMOVE deletes a clip and can close the gap. SPEED, GAIN, TITLE, CAPTION, MARKER, TRANSITION, MASK and FORMAT do what they say. GRADE sets numeric primary colour controls (exposure, contrast, saturation, temperature, tint, shadows, highlights, whites, blacks). LOOK applies a named colour preset. EFFECT applies or animates a video or audio effect. \
Use the requested operation names for production edits. PLACE_WITH_SOURCE_AUDIO places picture and source audio. PLACE_DIALOGUE binds one matching spoken excerpt to the requested destination. PLACE_AUDIO layers sound on the requested track. DUCK_TRACK lowers the bed across the requested interval with fades, TRACK_LEVEL sets a fader, and MATCH_COLOR uses a rendered timeline reference. REPLACE_PICTURE_KEEP_TIMING_AND_AUDIO keeps an occurrence's timing, effects, and existing audio. OVERLAY_PICTURE_KEEP_AUDIO adds picture over an existing scene without changing its underlying audio or length. Use focus for the current selection and playhead, sourceExcerpts for sampled image and transcript evidence, and sceneDecisions for prior decisions about the occurrence. If the selected original frame has been removed, ask for direction. \
NATIVE is for everything else the editor can do, and may run several FilmCraft commands as one step: ripple, roll, slip and slide edits, lift and extract between in and out marks, three-point edits, adding tracks, adjustment layers, nesting, multicamera, scene-cut detection, transcription and text-based cuts, audio ducking and loudness, track mixing, keyframes, labels. possibleCommands lists catalog entries that match this brief. \
EVIDENCE. Read recentEdits so finished work is not repeated. If frames are attached, the frames list says what each image shows; use what you see. If transcript is present, use its words and times. When the brief depends on speech or shot changes that you have not been given, plan the analysis as a native step (transcription or scene detection) and stop there: the review that follows will plan the cuts from its results. Use clarify only for something no available operation or analysis can supply, and say exactly what is missing. \
Return JSON matching this schema: ";
const EDITING: &str = "You operate the FilmCraft editor. Carry out currentMilestone and nothing else. Reply with ONE JSON object. \
Normally that is the action itself: an object whose op equals operation. Use real numeric media ids for place.item and timeline clip ids for other edits, taken from timeline; never invent an id. Times are seconds. For place, at is the timeline position, source is the start within the file and duration is required (copy the media duration for a whole clip). For the first N seconds of a file, use source 0 and duration N. For the beginning of the timeline, use at 0. These zero positions are already specified by the instruction. Default tracks are V1 and A1. Gain needs an audio clip and absolute dB. Trim uses signed frames. \
Use focus, sourceExcerpts and sceneDecisions. For replace_picture, clip is the existing occurrence, item is the replacement media ID and source is its in point. A cutaway must fit the existing sequence. For op native, commands run in order as one step, and the playhead, selection and in/out marks carry from one command to the next. Use command ids and parameter names exactly as given in commands. Where a parameter is described as ticks, write seconds as a string such as \"12.5s\"; prefer frame or seconds parameters when the command offers them. File, import and export commands are not available. \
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
    let workspace = s.dir.clone();
    run_in(s, c, plan_only, &workspace, false)
}
pub fn run_in(
    s: &mut Session,
    c: Config,
    plan_only: bool,
    workspace: &std::path::Path,
    editor_reviews: bool,
) -> Result<()> {
    ensure!(s.d.task.is_some(), "No brief to resume");
    let task = s.d.task.as_ref().unwrap();
    let reads = task.bindings.iter().skip(task.stage).any(|b| b["request"]["words"].as_array().is_some_and(|w| !w.is_empty()));
    let frozen = editor_reviews
        && task.shots.len() == task.plan.len()
        && task
            .shots
            .get(task.stage..)
            .is_some_and(|shots| shots.iter().all(Option::is_some))
        && (!reads || crate::shots::Reader::find(None).is_some());
    let model = if frozen {
        emit("Rendering the saved shot choices");
        None
    } else {
        emit("Connecting to the model");
        Some(Model::connect(c.clone(), workspace)?)
    };
    let schema = serde_json::to_value(schema_for!(Action))?;
    let variants = schema["oneOf"]
        .as_array()
        .context("Missing action schemas")?;
    let mut names = variants.iter().filter_map(kind).collect::<Vec<_>>();
    names.extend(["clarify", "place_dialogue"]);
    let instruction = json!({"type":"string","minLength":1,"maxLength":480});
    let general: Vec<_> = names
        .iter()
        .filter(|n| !matches!(**n, "cutaway" | "replace_picture" | "place_dialogue"))
        .map(|n| plan_name(n))
        .collect();
    let mut choices = vec![object(
        json!({"operation":{"enum":general},"instruction":instruction}),
        json!(["operation", "instruction"]),
    )];
    for op in ["cutaway", "replace_picture"] {
        let mut shot = variants
            .iter()
            .find(|v| kind(v) == Some(op))
            .context("Missing shot operation")?
            .clone();
        shot["properties"].as_object_mut().unwrap().remove("op");
        shot["required"]
            .as_array_mut()
            .unwrap()
            .retain(|v| v != "op");
        choices.push(object(
            json!({"operation":{"enum":[plan_name(op)]},"instruction":instruction,"shot":shot}),
            json!(["operation", "instruction", "shot"]),
        ));
    }
    choices.push(object(json!({"operation":{"enum":["place_dialogue"]},"instruction":instruction,"shot":object(
        json!({"choice":{"type":"string"},"at":{"type":"number","minimum":0}}),json!(["choice","at"]))}),json!(["operation","instruction","shot"])));
    let milestone = json!({"oneOf":choices});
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
    let can_see = model.as_ref().is_some_and(|model| model.vision);
    if can_see {
        tools.push(object(
            json!({"kind":{"const":"view"},"seconds":{"type":"array","minItems":1,"maxItems":6,"items":{"type":"number","minimum":0}},"item":{"type":"integer"}}),
            json!(["kind", "seconds"]),
        ));
    }
    let mut failures = 0;
    let mut view = editor::inspect(&s.current())?;
    let crate::footage::Footage { excerpts, speech } = match &model {
        Some(model) => crate::footage::collect(s, &view, &c, model, workspace)?,
        None => crate::footage::Footage::default(),
    };
    let mut lineage = std::collections::HashSet::new();
    let mut ancestor = Some(s.d.head);
    while let Some(index) = ancestor {
        if !lineage.insert(index) {
            break;
        }
        ancestor = s.d.history.get(index).and_then(|r| r.parent);
    }
    let mut search = String::new();
    let mut visited = std::collections::HashSet::new();
    loop {
        if workspace.join("pause.request").exists() {
            emit("Paused at a checkpoint");
            return Ok(());
        }
        let pending = s.d.task.as_ref().context("No active brief")?;
        if !pending.reviewing
            && pending.stage == pending.plan.len()
            && !pending.focus.is_null()
            && pending.edit_scope.is_none()
            && view["duration"].as_f64().unwrap_or(0.) > 0.
        {
            // Resolve the editorial constraint from direction alone, before showing
            // thousands of timeline occurrences or the implementation vocabulary.
            let shape = object(
                json!({"scope":{"enum":["overlay","retake","general"]}}),
                json!(["scope"]),
            );
            let scope = model.as_ref().context("Missing model for new direction")?.ask(
                "Determine the requested edit scope. overlay means add only new picture over a running scene, keeping the existing sound and sequence length. retake means change only the picture in an existing slot, keeping its timing and sound. general covers all other requests, including mixed tasks, audio edits and assembling an empty sequence. Use the latest direction. Return a JSON object with just scope, one of overlay, retake, general.",
                &json!({"direction":pending.brief}),shape,&[])?;
            let scope = scope["scope"]
                .as_str()
                .context("Model returned no edit scope")?;
            ensure!(
                matches!(scope, "overlay" | "retake" | "general"),
                "Invalid edit scope"
            );
            s.d.task.as_mut().unwrap().edit_scope = Some(scope.to_owned());
            s.save()?;
        }
        let task = s.d.task.as_ref().context("No active brief")?.clone();
        if editor_reviews && task.reviewing {
            s.finish("Awaiting editor review")?;
            return Ok(());
        }
        let mut window = json!({"duration":view["duration"],"name":view["name"],"settings":view["settings"],"videoTracks":view["videoTracks"],"audioMixer":view["audioMixer"]});
        for strip in window["audioMixer"].as_array_mut().into_iter().flatten() {
            if let Some(obj) = strip.as_object_mut() {
                obj.remove("volumeKeys");
            }
        }
        let mut max_count = excerpts.len();
        let focus = crate::project::focus_context(&task.focus, &view);
        let query = if search.is_empty() {
            task.plan
                .get(task.stage)
                .unwrap_or(&task.brief)
                .to_lowercase()
        } else {
            search.clone()
        };
        let at = focus["originalPlayhead"].as_f64();
        let selected = focus
            .pointer("/selected/current/clip")
            .and_then(Value::as_u64);
        let selected_item = focus
            .pointer("/selected/current/item")
            .and_then(Value::as_u64);
        let mut images: Vec<String> = Vec::new();
        for k in ["media", "clips", "markers", "captions", "transitions"] {
            let list = view[k].as_array().context("Invalid timeline")?;
            max_count = max_count.max(list.len());
            window[format!("{k}Count")] = json!(list.len());
            let mut ranked = list.iter().collect::<Vec<_>>();
            ranked.sort_by_cached_key(|r| {
                let named = r["name"]
                    .as_str()
                    .is_some_and(|n| !n.is_empty() && query.contains(&n.to_lowercase()));
                let target = (k == "clips" && selected.is_some() && r["id"].as_u64() == selected)
                    || (k == "media"
                        && selected_item.is_some()
                        && r["id"].as_u64() == selected_item);
                let distance = if k == "clips" {
                    at.map(|at| {
                        (r["start"].as_f64().unwrap_or(0.) - at)
                            .max(at - r["end"].as_f64().unwrap_or(0.))
                            .max(0.)
                            .to_bits()
                    })
                    .unwrap_or(0)
                } else {
                    0
                };
                (!named, !target, distance)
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
        let recent: Vec<_> = task
            .steps
            .iter()
            .rev()
            .take(12)
            .map(|r| json!({"stage":r["stage"],"action":r["action"],"summary":r["summary"],"matchedExcerpts":r["sourceEvidence"].as_array().into_iter().flatten().take(1).collect::<Vec<_>>()}))
            .collect();
        let current = task.plan.get(task.stage);
        let operation = task.operations.get(task.stage).map(String::as_str);
        let related: Vec<_> =
            s.d.archive
                .iter()
                .rev()
                .flat_map(|run| run["task"]["steps"].as_array().into_iter().flatten())
                .filter(|step| {
                    step["revision"]
                        .as_u64()
                        .is_some_and(|i| lineage.contains(&(i as usize)))
                })
                .filter(|step| {
                    step["affected"].as_array().into_iter().flatten().any(|r| {
                        Some(&r["clip"]) == focus.pointer("/selected/current/clip")
                            || focus["atPlayhead"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .any(|f| f.pointer("/current/clip") == Some(&r["clip"]))
                    })
                })
                .take(8)
                .map(|step| json!({"decision":step["summary"],"action":step["action"]}))
                .collect();
        let mut quotes = Vec::new();
        let direction = task
            .directions
            .last()
            .and_then(|d| d["note"].as_str())
            .unwrap_or("");
        let mut phrases = Vec::new();
        for instruction in [&query, direction, &task.brief] {
            let normalized = instruction.replace(['“', '”'], "\"");
            for phrase in normalized.split('"').skip(1).step_by(2) {
                let phrase = phrase.trim().to_lowercase();
                if !phrase.is_empty() && phrase.len() <= 600 && !phrases.contains(&phrase) {
                    phrases.push(phrase);
                }
            }
        }
        for phrase in phrases.iter().take(16) {
            for cues in speech.values() {
                quotes.extend(crate::dialogue::matches(cues, phrase, 8));
            }
        }
        let mut ranked = crate::footage::shortlist(&excerpts, &query, task.offset);
        if task.offset == 0 {
            ranked.retain(|candidate| {
                !quotes.iter().any(|q| {
                    q.item == candidate.item
                        && q.start == candidate.start
                        && q.end == candidate.end
                        && q.dialogue == candidate.dialogue
                })
            });
            ranked.splice(0..0, quotes.iter().take(16));
            ranked.truncate(16);
        }
        let choices = crate::footage::choices(&ranked, &window["media"], &query);
        let mut context = json!({"brief":task.brief,"lastDirection":task.directions.last(),"sceneDecisions":related,"focus":focus,"currentMilestone":current,"operation":operation,
            "timeline":window,"sourceExcerpts":ranked,"excerptCount":excerpts.len(),
            "offset":task.offset,"recentEdits":recent,"editorFeedback":task.feedback});
        if task.focus.is_null() {
            context["priorBriefs"] = json!(s
                .d
                .archive
                .iter()
                .rev()
                .take(2)
                .map(|r| json!({"brief":r["task"]["brief"],"result":r["result"]}))
                .collect::<Vec<_>>());
        }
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
            if can_see {
                let (labels, pngs) = survey(s, &view, 8);
                context["frames"] = json!(labels);
                images = pngs;
            }
            context["previousReviews"] =
                json!(task.reviews.iter().rev().take(3).collect::<Vec<_>>());
            ("You are the senior editor checking the assistant's cut. Compare the entire original brief with the inspected timeline, the verified edits, and any attached frames and transcript. Use sourceExcerpts as sampled evidence. Check each request in the brief in turn: is the right material there, in the right order, at the right length, with the requested sound, colour, text and transitions. Identify concrete omissions or conflicts. If an analysis step (transcription or scene detection) has produced results that the brief's cuts still depend on, answer revise and supply those cuts now. Pass only when the evidence supports the brief. Do not request extra creative changes. For revise, supply only the missing or corrective atomic operations, each with every number it needs. For pass or input, corrections must be empty. Use input only if a decision needs picture or dialogue evidence you were not given. State the evidence or the missing information in finding. Match schema: ", review_schema.clone())
        } else if let Some(op) = operation {
            progress(
                s,
                "Edit",
                &format!("Preparing step {} of {}", task.stage + 1, task.plan.len()),
            );
            context.as_object_mut().unwrap().remove("brief");
            context.as_object_mut().unwrap().remove("priorBriefs");
            context["canSeeFrames"] = json!(can_see);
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
            if can_see {
                let (labels, pngs) = survey(s, &view, 8);
                context["frames"] = json!(labels);
                images = pngs;
            }
            (PLANNING, plan_schema.clone())
        };
        let scoped_op = match task.edit_scope.as_deref() {
            Some("overlay") => Some("cutaway"),
            Some("retake") => Some("replace_picture"),
            _ => None,
        };
        let mut shape = shape;
        if operation.is_none() || task.reviewing {
            let list = if task.reviewing {
                "corrections"
            } else {
                "plan"
            };
            if let Some(op) = scoped_op {
                let variants = shape["properties"][list]["items"]["oneOf"]
                    .as_array_mut()
                    .context("Missing plan operations")?;
                variants.retain(|v| {
                    v.pointer("/properties/operation/enum/0") == Some(&json!(plan_name(op)))
                });
                variants.push(object(
                    json!({"operation":{"const":"clarify"},"instruction":{"type":"string"}}),
                    json!(["operation", "instruction"]),
                ));
                context["requestedPictureOperation"] = json!(plan_name(op));
            }
            for variant in shape["properties"][list]["items"]["oneOf"]
                .as_array_mut()
                .into_iter()
                .flatten()
            {
                let for_dialogue = variant.pointer("/properties/operation/enum/0")
                    == Some(&json!("place_dialogue"));
                let Some(shot) = variant.pointer_mut("/properties/shot") else {
                    continue;
                };
                shot["properties"].as_object_mut().unwrap().remove("item");
                let available: Vec<_> = choices
                    .iter()
                    .filter(|c| !for_dialogue || c.dialogue)
                    .map(|c| &c.label)
                    .collect();
                shot["properties"]["choice"] = if available.is_empty() {
                    json!({"type":"string"})
                } else {
                    json!({"enum":available})
                };
                for field in shot["required"].as_array_mut().into_iter().flatten() {
                    if field == "item" {
                        *field = json!("choice");
                    }
                }
            }
        }
        let example = if operation.is_none()
            && !task.reviewing
            && view["duration"].as_f64().unwrap_or(0.) > 0.
        {
            " Choose the operation by its effect on the original cut. Adding B-roll over dialogue uses overlay_picture_keep_audio. Changing the source of a selected shot uses replace_picture_keep_timing_and_audio. Adding both new picture and source sound uses place_with_source_audio."
        } else if operation.is_none() && !task.reviewing {
            r#" One valid example is {"plan":[{"instruction":"Place interview.mov from source 0s for 2s at timeline 0s","operation":"place_with_source_audio"}]}. Write each instruction as a single short sentence."#
        } else if task.reviewing {
            r#" Example for a satisfied brief: {"corrections":[],"finding":"The requested marker is present at 1s.","verdict":"pass"}."#
        } else if operation == Some("native") {
            r#" Example: {"op":"native","commands":[{"id":"timeline.slip","params":{"clip":12,"deltaFrames":-8}}]}."#
        } else {
            ""
        };
        let can_search = max_count > 16 && visited.len() < 12;
        let (shape, browsing) = if can_search {
            let inspect = object(
                json!({"kind":{"const":"inspect"},"query":{"type":"string","maxLength":240},"offset":{"type":"integer","minimum":0}}),
                json!(["kind", "query", "offset"]),
            );
            let mut options = json!({"oneOf":[shape,inspect]});
            if let Some(defs) = schema.get("definitions") {
                options["definitions"] = defs.clone();
            }
            (options," To search or page beyond displayed candidates, return kind inspect, a short query and offset (0 for a fresh ranking).")
        } else {
            (shape, "")
        };
        let answer = if let Some(Some(action)) = task.shots.get(task.stage) {
            Ok(json!(action))
        } else {
            model
                .as_ref()
                .context("Missing model for unbound edit")?
                .ask(
                    &format!("{prompt}{shape}.{example}{browsing}"),
                    &context,
                    shape,
                    &images,
                )
        };
        if workspace.join("pause.request").exists() {
            emit("Paused before applying the reply");
            return Ok(());
        }
        let apply = || -> Result<bool> {
            let value = answer?;
            if value["kind"] == "inspect" && can_search {
                let offset = value["offset"].as_u64().context("Missing search offset")? as usize;
                let term = value["query"].as_str().unwrap_or("").trim().to_lowercase();
                ensure!(
                    offset < max_count
                        && term.len() <= 240
                        && visited.insert((term.clone(), offset)),
                    "Choose a new search or page"
                );
                search = term;
                s.d.task.as_mut().unwrap().offset = offset;
                s.save()?;
                return Ok(false);
            }
            search.clear();
            visited.clear();
            if task.reviewing {
                let mut review: Review = serde_json::from_value(value)?;
                normalize_plan(&mut review.corrections, &names);
                ensure!(
                    !review.finding.trim().is_empty(),
                    "Review must explain its finding"
                );
                if review.verdict == "revise"
                    && task
                        .operations
                        .iter()
                        .all(|op| matches!(op.as_str(), "cutaway" | "replace_picture"))
                {
                    let t = s.d.task.as_mut().unwrap();
                    t.feedback = format!(
                        "Review the picture-only cut before adding further edits. {}",
                        review.finding
                    );
                    t.reviews
                        .push(json!({"verdict":"input","finding":t.feedback,"revision":s.d.head}));
                    s.save()?;
                    emit(&format!("Needs input: {}", review.finding));
                    return Ok(true);
                }
                if review.verdict == "revise" {
                    check_plan(&review.corrections, &names, task.plan.len())?;
                } else {
                    ensure!(
                        matches!(review.verdict.as_str(), "input" | "pass")
                            && review.corrections.is_empty(),
                        "Invalid review verdict"
                    );
                }
                let mut tried = task.attempts.clone();
                let bindings = bind_shots(s, &mut review.corrections, &view, &choices, model.as_ref(), &task, &excerpts, &mut tried)?;
                let t = s.d.task.as_mut().unwrap();
                t.attempts = tried;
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
                append_plan(t, review.corrections, bindings, &excerpts, &view);
                s.save()?;
                progress(s, "Refine", "Added corrective steps from the review");
                return Ok(false);
            }
            if operation.is_none() {
                let mut p: Plan = serde_json::from_value(value)?;
                normalize_plan(&mut p.plan, &names);
                check_plan(&p.plan, &names, task.plan.len())?;
                if let Some(op) = scoped_op {
                    ensure!(
                        p.plan
                            .iter()
                            .all(|m| m.operation == op || m.operation == "clarify"),
                        "Plan must respect the requested picture-only scope"
                    );
                }
                if view["clips"].as_array().is_some_and(Vec::is_empty) {
                    ensure!(!matches!(p.plan[0].operation.as_str(),"trim"|"move"|"remove"|"split"|"gain"|"speed"|"transition"),"The timeline is empty. Use place to add a source excerpt, or clarify if the edit requires a missing timeline clip.");
                }
                let mut tried = task.attempts.clone();
                let bindings = bind_shots(s, &mut p.plan, &view, &choices, model.as_ref(), &task, &excerpts, &mut tried)?;
                let t = s.d.task.as_mut().unwrap();
                t.attempts = tried;
                t.offset = 0;
                let asked = bindings.2["text"].as_str().map(str::to_owned);
                append_plan(t, p.plan, bindings, &excerpts, &view);
                t.feedback = asked.unwrap_or_default();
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
                        can_see,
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
                    let binding = task.bindings.get(task.stage).filter(|b| !b.is_null()).cloned();
                    let picture = matches!(action, Action::Cutaway { .. } | Action::ReplacePicture { .. });
                    if picture && binding.is_none() {
                        // A model's direct answer is only a proposal: bind it first, then apply the
                        // binding on the next pass. The model is not asked again for this step.
                        let shot = json!(action);
                        let nominee = shot["item"].as_u64();
                        let mut tried = task.attempts.clone();
                        let outcome = bind_picture(s, &view, model.as_ref(), &task, operation.unwrap_or(""), &shot, nominee, &excerpts, &mut tried)?;
                        let t = s.d.task.as_mut().unwrap();
                        t.attempts = tried;
                        t.shots.resize(t.plan.len(), None);
                        t.bindings.resize(t.plan.len(), Value::Null);
                        match outcome {
                            Bound::Shot(bound, frozen) => {
                                t.shots[t.stage] = Some(bound);
                                t.bindings[t.stage] = frozen;
                                t.question = Value::Null;
                                s.save()?;
                                return Ok(false);
                            }
                            Bound::Ask(q, frames) => {
                                t.feedback = q.clone();
                                t.question = json!({"text":q,"frames":frames});
                                s.save()?;
                                emit(&format!("Needs input: {q}"));
                                return Ok(true);
                            }
                        }
                    }
                    if let Some(b) = &binding {
                        // The evidence must still hold for the revision and files being edited now.
                        if let Err(e) = crate::shots::revalidate(s, &view, b) {
                            let q = format!("{e:#}");
                            let t = s.d.task.as_mut().unwrap();
                            t.shots[t.stage] = None;
                            t.bindings[t.stage] = Value::Null;
                            t.feedback = q.clone();
                            t.question = json!({"text":q,"frames":[]});
                            s.save()?;
                            emit(&format!("Stopped before applying: {q}"));
                            return Ok(true);
                        }
                        ensure!(
                            json!(action) == b["action"],
                            "The step differs from its verified shot choice"
                        );
                    }
                    let commands = editor::commands(&action, &view)?;
                    let label = current.context("Missing milestone")?;
                    progress(s, "Verify", "Applying edit and checking FilmCraft readback");
                    let evidence = task
                        .shot_evidence
                        .get(task.stage)
                        .filter(|v| !v.is_null())
                        .cloned()
                        .unwrap_or_else(|| {
                            json!(crate::footage::supporting(&excerpts, &action, &view))
                        });
                    let looker = match (&binding, crate::shots::Reader::find(model.as_ref())) {
                        (Some(b), Some(r)) if b["request"]["words"].as_array().is_some_and(|w| !w.is_empty()) => Some(crate::shots::Looker::new(&s.current(), r)?),
                        (Some(b), None) if b["request"]["words"].as_array().is_some_and(|w| !w.is_empty()) => {
                            bail!("The edited picture must be read before it is kept, but nothing here can read on-screen text. Nothing was changed.")
                        }
                        _ => None,
                    };
                    let check = |edited: &std::path::Path, after: &Value| -> Result<Value> {
                        match (&looker, &binding) {
                            (Some(l), Some(b)) => {
                                progress_line("Reading the edited timeline where the new picture is");
                                crate::shots::check_picture(l, edited, after, b)
                            }
                            _ => Ok(Value::Null),
                        }
                    };
                    let applied = s.edit_checked(
                        &commands,
                        label,
                        Some(&action),
                        Some(&view),
                        evidence,
                        Some(&check),
                    );
                    view = match applied {
                        Ok(v) => v,
                        // A verified shot that fails its readback or rendered check is not retried:
                        // the same binding would fail the same way. The last revision stays current.
                        Err(e) if binding.is_some() => {
                            let q = format!("{e:#}");
                            let t = s.d.task.as_mut().unwrap();
                            t.feedback = q.clone();
                            t.question = json!({"text":q,"frames":[]});
                            s.save()?;
                            emit(&format!("Stopped: {q}"));
                            return Ok(true);
                        }
                        Err(e) => return Err(e),
                    };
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
