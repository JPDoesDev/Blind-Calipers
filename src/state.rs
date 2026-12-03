//! Shared application state, saved averages, persistence and export.
//!
//! The state lives behind `Arc<Mutex<_>>` and is touched by three threads:
//! the caliper reader, the GUI, and the IPC server that backs the MCP tools.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub type Shared = Arc<Mutex<State>>;

/// A named, saved average. The individual readings are kept so it can be
/// restored into the active averaging session and extended.
#[derive(Clone, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub average: f64,
    pub decimals: usize,
    pub readings: Vec<(String, f64)>,
    /// Local time this entry was last saved (RFC 3339). Absent in older files.
    #[serde(default)]
    pub saved_at: Option<String>,
}

/// A measurement an AI asked for via MCP; shown prominently in the GUI and
/// filled by the next `count` numeric readings.
pub struct AiRequest {
    pub id: u64,
    pub prompt: String,
    pub count: usize,
    pub collected: Vec<(String, f64)>,
    pub cancelled: bool,
}

#[derive(Default)]
pub struct State {
    pub reading: Option<String>,
    pub at: Option<Instant>,
    pub reading_wall: Option<String>,
    pub connected: bool,
    pub status: String,
    /// When true, every new numeric reading is appended to `history`.
    pub averaging: bool,
    pub history: Vec<(String, f64)>,
    pub saved: Vec<Saved>,
    /// Name of the saved average last restored with Edit (or last saved).
    pub editing: Option<String>,
    pub request: Option<AiRequest>,
    pub next_request_id: u64,
    /// Short message shown in the GUI (e.g. export result) until it expires.
    pub notice: Option<(String, Instant)>,
}

/// Extract the numeric value from a caliper string such as " 1.5835" or "-0,12mm".
pub fn parse_value(text: &str) -> Option<f64> {
    let num: String = text
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '+'))
        .collect();
    num.replace(',', ".").parse::<f64>().ok()
}

/// Decimal places to show an average with: the most any reading used.
pub fn decimals_of(readings: &[(String, f64)]) -> usize {
    readings
        .iter()
        .map(|(t, _)| {
            t.split_once(['.', ',']).map_or(0, |(_, f)| {
                f.chars().take_while(|c| c.is_ascii_digit()).count()
            })
        })
        .max()
        .unwrap_or(0)
}

/// Summary statistics of a set of readings, as JSON.
pub fn stats_json(readings: &[(String, f64)]) -> Value {
    let n = readings.len();
    if n == 0 {
        return json!({ "count": 0 });
    }
    let vals: Vec<f64> = readings.iter().map(|(_, v)| *v).collect();
    let mean = vals.iter().sum::<f64>() / n as f64;
    let min = vals.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let stdev = if n > 1 {
        (vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt()
    } else {
        0.0
    };
    let d = decimals_of(readings);
    // Trim binary float noise (0.0109999999 → 0.011) without hiding real precision.
    let r = |x: f64| (x * 1e9).round() / 1e9;
    let (mean_r, stdev, min, max) = (r(mean), r(stdev), r(min), r(max));
    json!({
        "count": n,
        "average": mean_r,
        "average_text": format!("{mean:.d$}"),
        "decimals": d,
        "stdev": stdev,
        "min": min,
        "max": max,
        "spread": r(max - min),
        "readings": readings.iter().map(|(t, v)| json!({ "text": t, "value": v })).collect::<Vec<_>>(),
    })
}

pub fn now_rfc3339() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

impl State {
    pub fn average(&self) -> Option<f64> {
        if self.history.is_empty() {
            return None;
        }
        Some(self.history.iter().map(|(_, v)| v).sum::<f64>() / self.history.len() as f64)
    }

    pub fn decimals(&self) -> usize {
        decimals_of(&self.history)
    }

    /// Record a new reading from the caliper.
    pub fn commit_reading(&mut self, text: String) {
        if let Some(x) = parse_value(&text) {
            if self.averaging {
                self.history.push((text.clone(), x));
            }
            if let Some(r) = self.request.as_mut()
                && !r.cancelled
                && r.collected.len() < r.count
            {
                r.collected.push((text.clone(), x));
            }
        }
        self.reading = Some(text);
        self.at = Some(Instant::now());
        self.reading_wall = Some(now_rfc3339());
    }

    /// Save the active averaging history under `name`. Replaces an entry with
    /// the same name. Returns false if there is nothing to save.
    pub fn save_current(&mut self, name: &str) -> bool {
        let readings = self.history.clone();
        self.save_readings(name, readings)
    }

    pub fn save_readings(&mut self, name: &str, readings: Vec<(String, f64)>) -> bool {
        if readings.is_empty() || name.trim().is_empty() {
            return false;
        }
        let average = readings.iter().map(|(_, v)| v).sum::<f64>() / readings.len() as f64;
        let entry = Saved {
            name: name.trim().to_string(),
            average,
            decimals: decimals_of(&readings),
            readings,
            saved_at: Some(now_rfc3339()),
        };
        if let Some(i) = self.saved.iter().position(|s| s.name == entry.name) {
            self.saved[i] = entry;
        } else {
            self.saved.push(entry);
        }
        store_saved(&self.saved);
        true
    }

    /// Restore a saved average into the active session and turn averaging on.
    pub fn restore(&mut self, name: &str) -> bool {
        let Some(s) = self.saved.iter().find(|s| s.name == name).cloned() else {
            return false;
        };
        self.history = s.readings;
        self.averaging = true;
        self.editing = Some(s.name);
        true
    }

    pub fn delete(&mut self, name: &str) -> bool {
        let Some(i) = self.saved.iter().position(|s| s.name == name) else {
            return false;
        };
        self.saved.remove(i);
        if self.editing.as_deref() == Some(name) {
            self.editing = None;
        }
        store_saved(&self.saved);
        true
    }

    pub fn session_json(&self) -> Value {
        let mut v = stats_json(&self.history);
        v["averaging"] = json!(self.averaging);
        v["editing"] = json!(self.editing);
        v
    }

    pub fn set_notice(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }
}

pub fn saved_json(s: &Saved) -> Value {
    let mut v = stats_json(&s.readings);
    v["name"] = json!(s.name);
    v["saved_at"] = json!(s.saved_at);
    v
}

fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/share"))
        .join("blind-calipers")
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn saved_path() -> PathBuf {
    data_dir().join("saved.json")
}

pub fn load_saved() -> Vec<Saved> {
    std::fs::read(saved_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn store_saved(saved: &[Saved]) {
    match serde_json::to_vec_pretty(saved) {
        Ok(b) => {
            if let Err(e) = write_atomic(&saved_path(), &b) {
                eprintln!("failed to save {}: {e}", saved_path().display());
            }
        }
        Err(e) => eprintln!("failed to serialize saved averages: {e}"),
    }
}

/// Default export location: ~/Documents (or ~) with a timestamped name.
pub fn default_export_path() -> PathBuf {
    let docs = home().join("Documents");
    let dir = if docs.is_dir() { docs } else { home() };
    dir.join(format!(
        "calipers-export-{}.json",
        chrono::Local::now().format("%Y-%m-%d_%H%M%S")
    ))
}

/// Expand a leading `~/` and make relative paths relative to $HOME.
pub fn expand_path(p: &str) -> PathBuf {
    let p = p.trim();
    if p == "~" {
        home()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
    } else if Path::new(p).is_absolute() {
        PathBuf::from(p)
    } else {
        home().join(p)
    }
}

/// Write every saved average, with its readings and statistics, to `path`.
pub fn export_saved(saved: &[Saved], path: &Path) -> Result<PathBuf, String> {
    let mut path = path.to_path_buf();
    if path.extension().is_none() {
        path.set_extension("json");
    }
    let doc = json!({
        "app": "blind-calipers",
        "exported_at": now_rfc3339(),
        "units": "as sent by the caliper (not recorded)",
        "count": saved.len(),
        "averages": saved.iter().map(saved_json).collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
    write_atomic(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(t: &str) -> (String, f64) {
        (t.to_string(), parse_value(t).unwrap())
    }

    #[test]
    fn parses_caliper_strings() {
        assert_eq!(parse_value(" 1.5835"), Some(1.5835));
        assert_eq!(parse_value("-0,12mm"), Some(-0.12));
        assert_eq!(parse_value("+12.30"), Some(12.3));
        assert_eq!(parse_value("abc"), None);
    }

    #[test]
    fn decimals_is_the_maximum_used() {
        assert_eq!(decimals_of(&[r("1.5"), r("1.250"), r("2")]), 3);
        assert_eq!(decimals_of(&[r("0,12")]), 2);
        assert_eq!(decimals_of(&[]), 0);
    }

    #[test]
    fn stats_are_rounded_and_complete() {
        let s = stats_json(&[r("1.1605"), r("1.1715")]);
        assert_eq!(s["count"], 2);
        assert_eq!(s["average"], 1.166);
        assert_eq!(s["average_text"], "1.1660");
        assert_eq!(s["min"], 1.1605);
        assert_eq!(s["max"], 1.1715);
        assert_eq!(s["spread"], 0.011);
        assert_eq!(stats_json(&[])["count"], 0);
    }

    #[test]
    fn readings_fill_history_and_request() {
        let mut s = State::default();
        s.commit_reading("1.00".into());
        assert!(s.history.is_empty(), "averaging off: no history");

        s.averaging = true;
        s.request = Some(AiRequest {
            id: 1,
            prompt: "test".into(),
            count: 1,
            collected: vec![],
            cancelled: false,
        });
        s.commit_reading("2.00".into());
        s.commit_reading("3.00".into());
        assert_eq!(s.average(), Some(2.5));
        assert_eq!(s.request.as_ref().unwrap().collected.len(), 1);
    }

    #[test]
    fn expands_home_relative_paths() {
        assert_eq!(expand_path("~/a.json"), home().join("a.json"));
        assert_eq!(expand_path("b.json"), home().join("b.json"));
        assert_eq!(expand_path("/tmp/c.json"), PathBuf::from("/tmp/c.json"));
    }
}
