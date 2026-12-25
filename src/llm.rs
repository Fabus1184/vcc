//! The part where a compiler would be.
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

type Res<T> = Result<T, String>;

pub const MODEL: &str = "deepseek/deepseek-v4.1-flash-1214";
pub const SYSTEM: &str = include_str!("prompt.txt");
/// Output tokens, thinking included. OpenRouter sets credit aside for all of them while a
/// call runs, so the large budget is only for answers that did not fit into the small one.
const BUDGET: u32 = 32_000;
const LARGE_BUDGET: u32 = 128_000;
/// Questions with more characters get the large budget at once.
const LONG: usize = 20_000;
/// Longest pause in seconds before trying to reach the API again; the first is 1, then they double.
const PATIENCE: u64 = 32;

/// $VCC_PATIENCE is for the tests.
fn patience() -> u64 {
    std::env::var("VCC_PATIENCE").ok().and_then(|p| p.parse().ok()).unwrap_or(PATIENCE)
}
/// Errors after which the same question may well be answered.
pub const OUT_OF_TOKENS: &str = "the model ran out of output tokens";
pub const NOTHING: &str = "the model returned nothing";
const API: &str = "https://openrouter.ai/api/v1/chat/completions";

/// $VCC_API points the tests at a fake server.
fn api() -> String {
    std::env::var("VCC_API").unwrap_or(API.into())
}

/// Shared, so that connections are reused.
static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(1800))).http_status_as_error(false);
    config.max_idle_connections(256).max_idle_connections_per_host(256).build().into()
});

/// config.toml and cache/ live in the project directory.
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
impl Usage {
    /// Add these numbers to a JSON object.
    pub fn put(&self, object: &mut Value) {
        object["calls"] = self.calls.into();
        object["tokens_in"] = self.tokens_in.into();
        object["tokens_out"] = self.tokens_out.into();
        object["cost"] = self.cost.into();
    }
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
    pub messages: Vec<Value>,
    /// The model's thinking, by the index of the message it led to.
    pub thoughts: Vec<(usize, String)>,
    pub usage: Usage,
    /// Whether an answer was longer than the usual budget.
    pub cut_off: bool,
}

impl Chat {
    /// A new conversation with the same model.
    pub fn fresh(&self) -> Chat {
        Chat { model: self.model.clone(), effort: self.effort.clone(), key: self.key.clone(), messages: vec![], thoughts: vec![], usage: Usage::default(), cut_off: false }
    }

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

    /// Whether the answer will hardly fit into the usual budget.
    fn is_long(&self) -> bool {
        self.messages.iter().filter(|m| m["role"] == "user").any(|m| m["content"].as_str().is_some_and(|c| c.len() > LONG))
    }

    /// One model call. Its cost counts even if the answer is useless.
    pub fn ask(&mut self) -> Res<String> {
        let body = json!({
            "model": self.model,
            "messages": self.messages,
            "max_tokens": if self.cut_off || self.is_long() { LARGE_BUDGET } else { BUDGET },
            "reasoning": {"effort": self.effort},
            "usage": {"include": true},
        });
        let start = Instant::now();
        let mut wait = 1;
        let (status, reply) = loop {
            let sent = AGENT.post(api()).header("Authorization", &format!("Bearer {}", self.key)).send_json(&body);
            let answer = sent.map_err(|e| format!("could not reach the compiler: {e}")).and_then(|mut r| {
                let text = r.body_mut().read_to_string().map_err(|e| format!("could not read the reply: {e}"))?;
                Ok((r.status(), text))
            });
            // Too many requests, too much credit set aside for running ones, an overloaded
            // provider or network: come back later.
            let busy = match &answer {
                Ok((status, text)) => [429, 502, 503].contains(&status.as_u16()) || status.as_u16() == 402 && text.contains("in-flight"),
                Err(_) => true,
            };
            if busy && wait <= patience() {
                std::thread::sleep(Duration::from_secs(wait));
                wait *= 2;
                continue;
            }
            let (status, text) = answer?;
            let reply: Value = serde_json::from_str(&text).map_err(|_| format!("OpenRouter sent something that is not JSON (HTTP {status})"))?;
            break (status, reply);
        };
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
        }
        let error = if reply["error"].is_null() { &reply["choices"][0]["error"] } else { &reply["error"] };
        if !error.is_null() || !status.is_success() {
            return Err(format!("OpenRouter (HTTP {status}): {}", error["message"].as_str().unwrap_or("unknown error")));
        }
        let choice = &reply["choices"][0];
        let content = choice["message"]["content"].as_str().unwrap_or("").to_string();
        // Half an answer is no use, also not as part of the conversation.
        if choice["finish_reason"] == "length" {
            self.cut_off = true;
            return Err(OUT_OF_TOKENS.into());
        }
        if content.trim().is_empty() {
            return Err(NOTHING.into());
        }
        self.say("assistant", &content);
        if let Some(r) = choice["message"]["reasoning"].as_str() {
            self.thoughts.push((self.messages.len() - 1, r.into()));
        }
        Ok(content)
    }
}
