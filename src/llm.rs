//! The part where a compiler would be.
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Res<T> = Result<T, String>;

pub const MODEL: &str = "deepseek/deepseek-v4.1-flash-1214";
pub const SYSTEM: &str = include_str!("prompt.txt");
const API: &str = "https://openrouter.ai/api/v1/chat/completions";

/// $VCC_API points the tests at a fake server.
fn api() -> String {
    std::env::var("VCC_API").unwrap_or(API.into())
}

/// config.toml, costs.jsonl and cache/ live in the project directory.
pub fn home() -> PathBuf {
    std::env::var_os("VCC_HOME").unwrap_or(env!("CARGO_MANIFEST_DIR").into()).into()
}

pub fn api_key() -> Res<String> {
    if let Ok(k) = std::env::var("OPENROUTER_API_KEY") {
        return Ok(k);
    }
    let path = home().join("config.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("no OPENROUTER_API_KEY, and {}: {e}", path.display()))?;
    // Not showing the parser's message: it could quote the key.
    let t: toml::Table = text.parse().map_err(|_| format!("{} is not valid TOML", path.display()))?;
    t.get("openrouter_api_key").and_then(|k| k.as_str()).map(String::from).ok_or(format!("no openrouter_api_key in {}", path.display()))
}

#[derive(Default, Clone, Copy)]
pub struct Usage {
    pub calls: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cost: f64,
    pub seconds: f64,
}
impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, o: Usage) {
        self.calls += o.calls;
        self.tokens_in += o.tokens_in;
        self.tokens_out += o.tokens_out;
        self.cost += o.cost;
        self.seconds += o.seconds;
    }
}

pub struct Chat {
    pub model: String,
    pub effort: String,
    pub key: String,
    pub file: String,
    pub messages: Vec<Value>,
    /// The model's thinking, by the index of the message it led to.
    pub thoughts: Vec<(usize, String)>,
    pub usage: Usage,
}

impl Chat {
    pub fn say(&mut self, role: &str, text: &str) {
        self.messages.push(json!({"role": role, "content": text}));
    }

    /// The conversation, for --chat.
    pub fn transcript(&self) -> String {
        let mut out = String::new();
        for (i, m) in self.messages.iter().enumerate() {
            if let Some((_, t)) = self.thoughts.iter().find(|t| t.0 == i) {
                out += &format!("----- assistant, thinking -----\n{}\n", t.trim_end());
            }
            out += &format!("----- {} -----\n{}\n", m["role"].as_str().unwrap_or(""), m["content"].as_str().unwrap_or("").trim_end());
        }
        out
    }

    /// One model call. Its cost is logged before anything else can go wrong.
    pub fn ask(&mut self) -> Res<String> {
        let body = json!({
            "model": self.model,
            "messages": self.messages,
            "max_tokens": 32000,
            "reasoning": {"effort": self.effort},
            "usage": {"include": true},
        });
        let start = Instant::now();
        let mut response = ureq::post(api())
            .config()
            .timeout_global(Some(Duration::from_secs(600)))
            .http_status_as_error(false)
            .build()
            .header("Authorization", &format!("Bearer {}", self.key))
            .send_json(&body)
            .map_err(|e| format!("could not reach the compiler: {e}"))?;
        let status = response.status();
        let text = response.body_mut().read_to_string().map_err(|e| format!("could not read the reply: {e}"))?;
        let reply: Value = serde_json::from_str(&text).map_err(|_| format!("OpenRouter sent something that is not JSON (HTTP {status})"))?;
        let u = &reply["usage"];
        let usage = Usage {
            calls: 1,
            tokens_in: u["prompt_tokens"].as_u64().unwrap_or(0),
            tokens_out: u["completion_tokens"].as_u64().unwrap_or(0),
            cost: u["cost"].as_f64().unwrap_or(0.0),
            seconds: start.elapsed().as_secs_f64(),
        };
        if u.is_object() {
            self.usage += usage;
            record(&self.file, &self.model, usage);
        }
        let error = if reply["error"].is_null() { &reply["choices"][0]["error"] } else { &reply["error"] };
        if !error.is_null() || !status.is_success() {
            return Err(format!("OpenRouter (HTTP {status}): {}", error["message"].as_str().unwrap_or("unknown error")));
        }
        let choice = &reply["choices"][0];
        let content = choice["message"]["content"].as_str().unwrap_or("").to_string();
        self.say("assistant", &content);
        if let Some(r) = choice["message"]["reasoning"].as_str() {
            self.thoughts.push((self.messages.len() - 1, r.into()));
        }
        if choice["finish_reason"] == "length" {
            return Err("the model ran out of output tokens".into());
        }
        if content.trim().is_empty() {
            return Err("the model returned nothing".into());
        }
        Ok(content)
    }
}

fn ledger() -> PathBuf {
    home().join("costs.jsonl")
}

/// Append one call to the ledger. A single write, so parallel compiles do not mix lines.
fn record(file: &str, model: &str, u: Usage) {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line = json!({"time": time, "file": file, "model": model, "calls": u.calls, "tokens_in": u.tokens_in,
        "tokens_out": u.tokens_out, "cost": u.cost, "seconds": (u.seconds * 10.0).round() / 10.0});
    let r = std::fs::OpenOptions::new().create(true).append(true).open(ledger()).and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()));
    if let Err(e) = r {
        crate::ui::warn(&format!("could not log the cost to {}: {e}", ledger().display()));
    }
}

/// Every logged call: day, model, usage.
fn entries() -> Vec<(String, String, Usage)> {
    let text = std::fs::read_to_string(ledger()).unwrap_or_default();
    let parse = |l: &str| {
        let v: Value = serde_json::from_str(l).ok()?;
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        let u = Usage { calls: n("calls"), tokens_in: n("tokens_in"), tokens_out: n("tokens_out"), cost: v["cost"].as_f64()?, seconds: v["seconds"].as_f64().unwrap_or(0.0) };
        Some((day(n("time")), v["model"].as_str()?.to_string(), u))
    };
    text.lines().filter_map(parse).collect()
}

/// UTC date of a Unix time.
fn day(time: u64) -> String {
    let z = (time / 86400) as i64 + 719468;
    let era = z / 146097;
    let doe = z % 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    format!("{}-{m:02}-{d:02}", yoe + era * 400 + (m <= 2) as i64)
}

pub fn total() -> Usage {
    let mut t = Usage::default();
    entries().into_iter().for_each(|e| t += e.2);
    t
}

/// The table behind `vcc --costs`.
pub fn overview() -> String {
    use crate::ui::{out, BOLD, DIM};
    let all = entries();
    let row = |name: &str, calls: &str, tokens_in: &str, tokens_out: &str, cost: &str| format!("{name:<40} {calls:>6} {tokens_in:>11} {tokens_out:>11} {cost:>11}");
    let usage = |name: &str, u: &Usage| row(name, &u.calls.to_string(), &u.tokens_in.to_string(), &u.tokens_out.to_string(), &format!("${:.5}", u.cost));
    let mut lines = vec![];
    for title in ["day", "model"] {
        let mut groups: std::collections::BTreeMap<&str, Usage> = Default::default();
        for (day, model, u) in &all {
            *groups.entry(if title == "day" { day } else { model }).or_default() += *u;
        }
        lines.push(out(DIM, &row(title, "calls", "tokens in", "tokens out", "cost")));
        lines.extend(groups.iter().map(|(k, u)| usage(k, u)));
        lines.push(String::new());
    }
    lines.push(out(BOLD, &usage("total", &total())));
    lines.join("\n") + "\n"
}
