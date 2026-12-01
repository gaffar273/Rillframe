use crate::{
    editor::{self, Action},
    model::{Config, Model},
    project::Session,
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
fn bind_shots(
    items: &[Milestone],
    view: &Value,
    choices: &[crate::footage::Choice],
) -> Result<Vec<Option<Action>>> {
    items
        .iter()
        .map(|m| {
            if !matches!(
                m.operation.as_str(),
                "cutaway" | "replace_picture" | "place_dialogue"
            ) {
                return Ok(None);
            }
            let mut spec = m
                .shot
                .clone()
                .context("A shot choice must specify its item ID and exact source range")?;
            let values = spec
                .as_object_mut()
                .context("A shot choice must be an object")?;
            let label = values
                .remove("choice")
                .context("Select a source choice from the displayed candidates")?;
            let chosen = choices
                .iter()
                .find(|c| label == c.label)
                .context("Unknown source choice")?;
            if m.operation == "place_dialogue" {
                ensure!(
                    chosen.dialogue,
                    "Select a transcript excerpt for this dialogue edit"
                );
                let (start, end) = chosen.range.context("Missing dialogue timecodes")?;
                let at = values
                    .get("at")
                    .and_then(Value::as_f64)
                    .context("Missing dialogue destination")?;
                let action = Action::Place {
                    item: chosen.item,
                    source: Some(start),
                    duration: end - start,
                    at,
                    track: Some("V1".into()),
                    insert: None,
                };
                editor::commands(&action, view)?;
                return Ok(Some(action));
            }
            values.insert("item".into(), json!(chosen.item));
            values.insert("op".into(), json!(m.operation));
            let action: Action = serde_json::from_value(spec)?;
            editor::commands(&action, view)?;
            if let Some((start, end)) = chosen.range {
                let (source, duration) = match &action {
                    Action::Cutaway {
                        source, duration, ..
                    } => (*source, *duration),
                    Action::ReplacePicture { clip, source, .. } => {
                        let target = crate::finishing::clip(view, *clip)?;
                        (
                            *source,
                            target["sourceOut"].as_f64().unwrap_or(0.)
                                - target["sourceIn"].as_f64().unwrap_or(0.),
                        )
                    }
                    _ => unreachable!(),
                };
                ensure!(
                    source < end && source + duration > start,
                    "Requested source range does not contain the chosen evidence"
                );
            }
            Ok(Some(action))
        })
        .collect()
}
fn append_plan(
    task: &mut crate::project::Task,
    items: Vec<Milestone>,
    bindings: Vec<Option<Action>>,
    excerpts: &[crate::footage::Excerpt],
    view: &Value,
) {
    task.shots.resize(task.plan.len(), None);
    task.shot_evidence.resize(task.plan.len(), Value::Null);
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
    println!("{}", json!({"event":message,"phase":phase,"task":s.d.task}));
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Reply {
    Edit { action: Action },
    Inspect { offset: usize },
    Blocked { reason: String },
}
pub fn emit(s: &str) {
    println!("{}", json!({"event":s}));
}

const PLANNING:&str="Turn the brief into an ordered array of atomic editing operations. Each milestone performs exactly ONE editing action on ONE item. Put separate requested edits in separate milestones. Preserve filenames, wording and timecodes. PLACE_DIALOGUE places a spoken line with picture and sound. Choose a matching transcript excerpt and its timeline destination at; the engine resolves the source in and out. Use clarify if dialogue evidence is missing. PLACE_WITH_SOURCE_AUDIO adds footage and its audio to the sequence. Taking the first N seconds of a file is ONE placement with duration N. TRIM adjusts the edge of a clip that is ALREADY on the timeline. SPLIT cuts a timeline clip at a position. MOVE changes a timeline clip position. MARKER names a point in time. TITLE overlays text. CAPTION adds subtitles. PLACE_AUDIO layers sound only on the requested audio track, including the next track. DUCK_TRACK lowers a bed track for the timeline interval at and duration, with fade seconds at each end and a positive reduction_db. TRACK_LEVEL sets one track fader in dB for the whole sequence. MATCH_COLOR grades a target clip at timeline at using the rendered timeline reference in seconds. GRADE sets numeric Lumetri primary controls including exposure, contrast, saturation, temperature, shadows and highlights. LOOK applies a named color preset. EFFECT applies or animates a video or audio effect. MASK adds an opacity mask. TRANSITION can name an effect. Use the original specified text and timings in each instruction. REPLACE_PICTURE_KEEP_TIMING_AND_AUDIO swaps the source picture of one selected timeline occurrence, retaining its timing, grade, effects and underlying audio. Choose it for a different shot in an existing slot. OVERLAY_PICTURE_KEEP_AUDIO overlays a video excerpt with source audio excluded, preserving existing dialogue, underlying clips and duration. Use it for reaction shots and B-roll over existing audio. For here use focus; distinguish the selected occurrence from the clips at the playhead. If its original frame has been removed ask for direction. SourceExcerpts are timestamped sampled picture descriptions and transcript evidence. Choose the source by the observation that supports the requested picture. For a replacement, clip is the existing timeline occurrence and choice describes the desired new picture. Choose a real source range, destination and editorial reason in each excerpt milestone. Never invent dialogue, identities, or unseen action. SceneDecisions apply to this occurrence. Read recentEdits to avoid repeating completed work. For instructions that require unsupported operations or unseen footage, use clarify and state exactly what information is needed. Return JSON matching this schema: ";
const EDITING:&str="Translate currentMilestone into exactly one JSON action object. Example for placing the first 2 seconds of media with id 8 uses op place, item 8, at 0, source 0 and duration 2. The media id IS the item number. Use real numeric media IDs for place.item, timeline clip IDs for other edits. For place, duration is required. For a full clip copy its duration from the inventory. Default video track is V1; audio is A1. Times are seconds. Place.at is the timeline position and source is the start within the file. Gain uses an audio clip and absolute dB. Trim uses signed frames.  Use focus, sourceExcerpts and sceneDecisions. For replace_picture, clip is the existing occurrence, item is the replacement media ID, source is its in point. A cutaway places picture over the existing sound and must fit the sequence. Return JSON matching this schema: ";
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
    let frozen = editor_reviews
        && task.shots.len() == task.plan.len()
        && task
            .shots
            .get(task.stage..)
            .is_some_and(|shots| shots.iter().all(Option::is_some));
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
                &json!({"direction":pending.brief}),shape)?;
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
            context["previousReviews"] =
                json!(task.reviews.iter().rev().take(3).collect::<Vec<_>>());
            ("Review the entire original brief against this inspected timeline and verified edits. Identify concrete omissions or conflicts in the requested result. Pass only when the available metadata and verified edits support the brief. Do not request extra creative changes. For revise, supply only the missing or corrective atomic operations. For pass or input, corrections must be empty. Use sourceExcerpts as sampled evidence. Request input when a creative judgment requires unavailable picture or sound. State the evidence or missing information in finding. Match schema: ", review_schema.clone())
        } else if let Some(op) = operation {
            progress(
                s,
                "Edit",
                &format!("Preparing step {} of {}", task.stage + 1, task.plan.len()),
            );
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
            let mut shape = variant.clone();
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
            r#" One valid example is {"plan":[{"instruction":"Place intro.mp4 from source 3s for 2s at timeline 0s","operation":"place_with_source_audio"}]}. Write each instruction as a single short sentence."#
        } else if task.reviewing {
            r#" Example for a satisfied brief: {"corrections":[],"finding":"The requested marker is present at 1s.","verdict":"pass"}."#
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
                let bindings = bind_shots(&review.corrections, &view, &choices)?;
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
                let bindings = bind_shots(&p.plan, &view, &choices)?;
                let t = s.d.task.as_mut().unwrap();
                t.offset = 0;
                append_plan(t, p.plan, bindings, &excerpts, &view);
                t.feedback.clear();
                s.save()?;
                progress(s, "Plan", "Edit plan saved");
                return Ok(plan_only);
            }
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
                    s.d.task.as_mut().unwrap().offset = offset;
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
                    let evidence = task
                        .shot_evidence
                        .get(task.stage)
                        .filter(|v| !v.is_null())
                        .cloned()
                        .unwrap_or_else(|| {
                            json!(crate::footage::supporting(&excerpts, &action, &view))
                        });
                    view = s.edit_with_evidence(
                        &commands,
                        label,
                        Some(&action),
                        Some(&view),
                        evidence,
                    )?;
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
