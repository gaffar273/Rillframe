use crate::editor;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{fs, path::Path};

/// FilmCraft's WAV mixdown is signed interleaved 16-bit PCM. Read RIFF chunk
/// boundaries so metadata chunks and padding never count as sound.
fn levels(bytes: &[u8]) -> Result<Value> {
    ensure!(
        bytes.get(..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WAVE"),
        "Invalid rendered WAV"
    );
    let mut format = false;
    let mut offset = 12;
    while let Some(header) = bytes.get(offset..offset + 8) {
        let size = u32::from_le_bytes(header[4..8].try_into()?) as usize;
        let end = offset + 8 + size;
        let chunk = bytes
            .get(offset + 8..end)
            .context("Truncated rendered WAV")?;
        if &header[..4] == b"fmt " {
            format = chunk.get(..2) == Some(&[1, 0]) && chunk.get(14..16) == Some(&[16, 0]);
        }
        if &header[..4] == b"data" {
            ensure!(
                format && size >= 2 && size % 2 == 0,
                "Expected 16-bit PCM mixdown"
            );
            let mut peak = 0u16;
            let mut full = 0usize;
            let mut energy = 0.0;
            for sample in chunk.chunks_exact(2) {
                let v = i16::from_le_bytes([sample[0], sample[1]]);
                peak = peak.max(v.unsigned_abs());
                full += usize::from(v == i16::MAX || v == i16::MIN);
                energy += (f64::from(v) / 32768.).powi(2);
            }
            let db = |v: f64| (v > 0.).then(|| 20. * v.log10());
            return Ok(
                json!({"peakDbfs":db(f64::from(peak)/32768.),"rmsDbfs":db((energy/(size/2) as f64).sqrt()),"fullScaleSamples":full}),
            );
        }
        offset = end + size % 2;
    }
    anyhow::bail!("Missing rendered samples")
}

pub fn mix(project: &Path, start: f64, end: f64) -> Result<Value> {
    ensure!(
        start >= 0. && end > start && end - start <= 12.00001,
        "Choose up to twelve seconds of timeline audio"
    );
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mix.wav");
    editor::cli(
        Some(project),
        None,
        &[
            "export",
            path.to_str().context("Invalid audio path")?,
            "--format",
            "wav",
            "--start",
            &start.to_string(),
            "--end",
            &end.to_string(),
        ],
        None,
    )?;
    let mut levels = levels(&fs::read(path)?)?;
    levels["start"] = json!(start);
    levels["end"] = json!(end);
    Ok(levels)
}

fn histogram(project: &Path, at: f64) -> Result<Vec<Vec<f64>>> {
    let scopes: Value = serde_json::from_str(&editor::cli(
        Some(project),
        None,
        &[
            "exec",
            "scopes.read",
            &json!({"scopes":["histogram"],"seconds":at,"scale":0.25}).to_string(),
        ],
        None,
    )?)?;
    ["r", "g", "b"]
        .iter()
        .map(|key| {
            let bins = scopes["histogram"][key]
                .as_array()
                .context("Missing RGB histogram")?;
            ensure!(bins.len() == 256, "Invalid RGB histogram");
            let mut cdf = Vec::with_capacity(256);
            let mut sum = 0.;
            for count in bins {
                sum += count.as_f64().context("Invalid histogram bin")?;
                cdf.push(sum);
            }
            ensure!(sum > 0., "Frame has no samples");
            Ok(cdf.into_iter().map(|n| n / sum).collect())
        })
        .collect()
}

pub fn color_delta(project: &Path, at: f64, reference: f64) -> Result<f64> {
    let target = histogram(project, at)?;
    let reference = histogram(project, reference)?;
    Ok(target
        .iter()
        .flatten()
        .zip(reference.iter().flatten())
        .map(|(a, b)| (a - b).abs())
        .sum::<f64>()
        / (3. * 255.))
}
