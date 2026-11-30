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

const PLANNING:&str="Turn the brief into an ordered array of atomic editing operations. Each milestone performs exactly ONE editing action on ONE item. Put separate requested edits in separate milestones. Preserve filenames, wording and timecodes. PLACE adds a source file or excerpt from the media bin onto the timeline. Taking the first N seconds of a file is ONE place operation with duration N. TRIM adjusts the edge of a clip that is ALREADY on the timeline. SPLIT cuts a timeline clip at a position. MOVE changes a timeline clip position. MARKER names a point in time. TITLE overlays text. CAPTION adds subtitles. GRADE sets numeric Lumetri primary controls including exposure, contrast, saturation, temperature, shadows and highlights. LOOK applies a named color preset. EFFECT applies or animates a video or audio effect. MASK adds an opacity mask. TRANSITION can name an effect. Use the original specified text and timings in each instruction. Read recentEdits to avoid repeating completed work. For instructions that require unsupported operations or unseen footage, use clarify and state exactly what information is needed. Return JSON matching this schema: ";
const EDITING:&str="Translate currentMilestone into exactly one JSON action object. Example for placing the first 2 seconds of media with id 8 uses op place, item 8, at 0, source 0 and duration 2. The media id IS the item number. Use real numeric media IDs for place.item, timeline clip IDs for other edits. For place, duration is required. For a full clip copy its duration from the inventory. Default video track is V1; audio is A1. Times are seconds. Place.at is the timeline position and source is the start within the file. Gain uses an audio clip and absolute dB. Trim uses signed frames.  You can see timeline metadata only. Return JSON matching this schema: ";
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
    let mut failures = 0;
    let mut view = editor::inspect(&s.current())?;
    loop {
        if s.dir.join("pause.request").exists() {
            emit("Paused at a checkpoint");
            return Ok(());
        }
        let task = s.d.task.as_ref().context("No active brief")?.clone();
        let mut window = view.clone();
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
            context["previousReviews"] =
                json!(task.reviews.iter().rev().take(3).collect::<Vec<_>>());
            ("Review the entire original brief against this inspected timeline and verified edits. Identify concrete omissions or conflicts in the requested result. Pass only when the available metadata and verified edits support the brief. Do not request extra creative changes. For revise, supply only the missing or corrective atomic operations. For pass or input, corrections must be empty. Use input if picture or dialogue evidence is needed. State the evidence or missing information in finding. Match schema: ", review_schema.clone())
        } else if let Some(op) = operation {
            progress(
                s,
                "Edit",
                &format!("Preparing step {} of {}", task.stage + 1, task.plan.len()),
            );
            context.as_object_mut().unwrap().remove("brief");
            context.as_object_mut().unwrap().remove("priorBriefs");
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
        let example = if operation.is_none() && !task.reviewing {
            r#" One valid example is {"plan":[{"instruction":"Place intro.mp4 from source 3s for 2s at timeline 0s","operation":"place"}]}. Write each instruction as a single short sentence."#
        } else if task.reviewing {
            r#" Example for a satisfied brief: {"corrections":[],"finding":"The requested marker is present at 1s.","verdict":"pass"}."#
        } else {
            ""
        };
        let answer = model.ask(&format!("{prompt}{shape}.{example}"), &context, shape);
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
