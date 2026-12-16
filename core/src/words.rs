//! Caption words from takes/<slug>/words.json (faster-whisper timings).

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize, PartialEq, Default)]
pub struct Word {
    pub w: String,
    pub s: f32,
    pub e: f32,
    /// Who says it, for two-person conversations: a captions layer colours each
    /// line by its speaker (`speakers`) and starts a new line when the speaker changes.
    #[serde(default)]
    pub speaker: Option<String>,
}

pub fn load(path: &std::path::Path, offset: f32) -> anyhow::Result<Vec<Word>> {
    let s = std::fs::read_to_string(path)?;
    let mut v: Vec<Word> = serde_json::from_str(&s)?;
    for w in &mut v {
        w.w = w.w.trim().to_string();
        w.s -= offset;
        w.e -= offset;
    }
    Ok(v)
}
