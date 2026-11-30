use crate::editor::{self, command, TICKS};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::sync::OnceLock;

pub fn catalog() -> Result<&'static Value> {
    static CACHE: OnceLock<Value> = OnceLock::new();
    if let Some(c) = CACHE.get() {
        return Ok(c);
    }
    let effects: Value = serde_json::from_str(&editor::cli(
        None,
        None,
        &["exec", "effects.list", "detail=true"],
        None,
    )?)?;
    let looks: Value = serde_json::from_str(&editor::cli(
        None,
        None,
        &["exec", "lumetri.presets"],
        None,
    )?)?;
    let _ = CACHE.set(json!({"effects":effects,"looks":looks["presets"]}));
    Ok(CACHE.get().unwrap())
}
pub fn definition(id: &str) -> Result<&'static Value> {
    catalog()?["effects"]
        .as_array()
        .context("Missing effect library")?
        .iter()
        .find(|e| {
            [&e["id"], &e["name"]]
                .iter()
                .any(|n| n.as_str().is_some_and(|n| n.eq_ignore_ascii_case(id)))
        })
        .with_context(|| format!("Unknown FilmCraft effect {id}"))
}
pub fn stack(clip: &Value) -> &[Value] {
    clip["effects"].as_array().map(Vec::as_slice).unwrap_or(&[])
}
pub fn clip(s: &Value, id: u64) -> Result<&Value> {
    s["clips"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["id"] == id)
        .context("Select a timeline clip")
}
pub fn video(c: &Value) -> bool {
    c["track"].as_str().is_some_and(|t| t.starts_with('V'))
}
pub fn installed<'a>(c: &'a Value, id: &str) -> Option<&'a Value> {
    stack(c).iter().find(|e| e["effect"] == id)
}
pub fn ensure_effect(c: &Value, def: &Value, cmds: &mut Vec<Value>) -> Result<()> {
    ensure!(
        def["kind"] == if video(c) { "Video" } else { "Audio" },
        "Effect type does not match this track"
    );
    if installed(c, def["id"].as_str().unwrap_or("")).is_none() {
        cmds.push(command(
            "effects.apply",
            json!({"clips":[c["id"]],"effect":def["id"]}),
        ));
    }
    Ok(())
}
pub fn set(c: &Value, def: &Value, key: &str, value: &Value, at: Option<f64>) -> Result<Value> {
    let p = def["paramInfo"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["id"] == key)
        .context("Unknown effect parameter")?;
    match p["type"].as_str().unwrap_or(""){
        "float"|"int"|"integer"|"angle" => {
            let n=value.as_f64().context("Expected numeric parameter")?;
            ensure!(p["min"].as_f64().is_none_or(|lo|n>=lo)&&p["max"].as_f64().is_none_or(|hi|n<=hi),"Parameter is outside the editor range");
        }
        "wheel"=>ensure!(value.as_array().is_some_and(|v|v.len()==2 && v.iter().all(|n|n.as_f64().is_some_and(|d|(-1.0..=1.0).contains(&d)))),"Use normalized wheel coordinates"),
        "curve"=>{let pts=value.as_array().context("Supply curve points")?;ensure!(pts.len()>=2 && pts.len()<=64 && pts.iter().all(|p|p.as_array().is_some_and(|v|v.len()==2 && v.iter().all(|n|n.as_f64().is_some_and(|d|(0.0..=1.0).contains(&d))))) && pts.windows(2).all(|p|p[0][0].as_f64()<p[1][0].as_f64()),"Use ordered normalized curve points");}
        "bool"=>ensure!(value.is_boolean(),"Expected a boolean"),
        "choice"=>ensure!(p["options"].as_array().is_some_and(|opts|opts.contains(value)||value.as_u64().is_some_and(|i|(i as usize)<opts.len())),"Unknown choice"),
        "color"=>ensure!(value.as_str().is_some_and(|v|v.starts_with('#')&&matches!(v.len(),7|9)&&v[1..].bytes().all(|b|b.is_ascii_hexdigit())),"Use #RRGGBB or #RRGGBBAA"),
        "point"|"point2"|"point2d"=>ensure!(value.as_array().is_some_and(|a|a.len()==2&&a.iter().all(Value::is_number)),"Use two numeric coordinates"),
        _=>anyhow::bail!("This parameter uses a specialized FilmCraft control. Open the native editor to edit it."),
    }
    let mut args = json!({"clip":c["id"],"effect":def["id"],"param":key,"value":value});
    if let Some(t) = at {
        let start = c["start"].as_f64().unwrap_or(0.);
        ensure!(
            p["animatable"] == true && t >= start && t < c["end"].as_f64().unwrap_or(0.),
            "Keyframe must be inside the clip on an animatable parameter"
        );
        let delta = (t - start) * c["speed"].as_f64().unwrap_or(1.).abs();
        let media = if c["reverse"] == true {
            c["sourceOut"].as_f64().unwrap_or(0.) - delta
        } else {
            c["sourceIn"].as_f64().unwrap_or(0.) + delta
        };
        args["time"] = json!((media * TICKS).round() as i64);
        args["keyframe"] = json!(true);
    }
    Ok(command("effects.setParam", args))
}
pub fn num_read(e: &Value, key: &str) -> Option<f64> {
    let s = e["params"][key]["value"].as_str()?;
    s.split_once('(')?.1.strip_suffix(')')?.parse().ok()
}
