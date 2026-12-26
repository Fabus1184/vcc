//! The part where a compiler would be.
use serde_json::{json, Value};
use std::path::PathBuf;
use std::io::{BufRead, BufReader};
use std::sync::{mpsc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, info, trace, warn};

type Res<T> = Result<T, String>;

pub const MODEL: &str = "deepseek/deepseek-v4.1-flash-1214";
pub const SYSTEM: &str = include_str!("prompt.txt");
/// Output tokens a call may use, thinking included: for every call, and for every line of C.
/// Usual are 50 per line, and 200 are the most seen. OpenRouter sets credit aside for all of
/// them while a call runs, and a small limit soon stops a model that thinks in circles.
const TOKENS: u32 = 8_000;
const TOKENS_PER_LINE: u32 = 500;
/// More than this no model writes.
const MOST_TOKENS: u32 = 128_000;

pub fn budget(lines: usize) -> u32 {
    (TOKENS + TOKENS_PER_LINE.saturating_mul(lines as u32)).min(MOST_TOKENS)
}

/// Longest pause in seconds before trying to reach the API again; the first is 1, then they double.
const PATIENCE: u64 = 32;

/// $VCC_PATIENCE is for the tests.
fn patience() -> u64 {
    std::env::var("VCC_PATIENCE").ok().and_then(|p| p.parse().ok()).unwrap_or(PATIENCE)
}
/// Errors after which the same question may well be answered.
pub const OUT_OF_TOKENS: &str = "the model ran out of output tokens";
pub const REFUSED: &str = "the model refuses to compile this";
pub const NOTHING: &str = "the model returned nothing";
const OPENROUTER: &str = "https://openrouter.ai/api/v1/chat/completions";
const ANTHROPIC: &str = "https://api.anthropic.com/v1/messages";

/// Dollars per million tokens in, in from the prompt cache, and out: Anthropic's answers do not
/// say what they cost.
const CLAUDE: [(&str, f64, f64, f64); 4] = [
    ("claude-haiku-5-5", 0.1, 0.01, 0.5),
    ("claude-sonnet-5-6", 2.0, 0.1, 10.0),
    ("claude-opus-5-6", 4.0, 0.2, 20.0),
    ("claude-fable-5-2", 8.0, 0.2, 40.0),
];
/// How much more a token costs that goes into the cache.
const CACHING: f64 = 1.25;
/// Haiku costs five times as much for questions with more tokens.
const HAIKU_LONG: u64 = 100_000;

/// OpenRouter's names have the maker in front, so this one is for Anthropic itself.
fn is_claude(model: &str) -> bool {
    model.starts_with("claude-")
}
/// `tokens_in` are all of them, also those from and for the cache.
fn claude_cost(model: &str, tokens_in: u64, cached: u64, caching: u64, tokens_out: u64) -> f64 {
    let Some((name, i, c, o)) = CLAUDE.into_iter().find(|c| c.0 == model) else { return 0.0 };
    let long = if name.contains("haiku") && tokens_in > HAIKU_LONG { 5.0 } else { 1.0 };
    let fresh = tokens_in.saturating_sub(cached + caching);
    ((fresh as f64 + caching as f64 * CACHING) * i + cached as f64 * c + tokens_out as f64 * o) * long / 1e6
}

/// How many calls the provider takes at once. Nobody says so beforehand, so start without a
/// limit, go down to what still ran when a call was turned away, and feel the way up again.
struct Gate {
    running: usize,
    limit: usize,
    /// Answers since the limit last changed, and in all.
    since: usize,
    answers: u64,
}
static GATE: Mutex<Gate> = Mutex::new(Gate { running: 0, limit: usize::MAX, since: 0, answers: 0 });
static ROOM: Condvar = Condvar::new();

impl Gate {
    fn enter() {
        let mut g = ROOM.wait_while(GATE.lock().unwrap(), |g| g.running >= g.limit).unwrap();
        g.running += 1;
    }
    /// Returns the number of answers so far.
    fn leave(turned_away: bool) -> u64 {
        let mut g = GATE.lock().unwrap();
        g.running -= 1;
        if turned_away {
            g.limit = g.limit.min(g.running).max(1);
            g.since = 0;
            debug!(limit = g.limit, "turned away, fewer calls at the same time");
        } else {
            g.answers += 1;
            g.since += 1;
            if g.since >= g.limit {
                g.limit += 1;
                g.since = 0;
            }
        }
        ROOM.notify_all();
        g.answers
    }
}

/// Shared, so that connections are reused.
static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(1800))).http_status_as_error(false);
    config.max_idle_connections(256).max_idle_connections_per_host(256).build().into()
});

/// cache/ lives in the project directory.
pub fn home() -> PathBuf {
    std::env::var_os("VCC_HOME").unwrap_or(env!("CARGO_MANIFEST_DIR").into()).into()
}

/// Fill the environment from .env in the current directory. Only these names, and only what is
/// not set: the .env of some project must not send the key elsewhere.
pub fn load_dotenv() {
    let text = std::fs::read_to_string(".env").unwrap_or_default();
    for l in text.lines() {
        let l = l.trim();
        let Some((name, value)) = l.strip_prefix("export ").unwrap_or(l).split_once('=') else { continue };
        let (name, value) = (name.trim(), value.trim());
        let bare = ['"', '\''].iter().find_map(|&q| value.strip_prefix(q)?.strip_suffix(q)).unwrap_or(value);
        if ["OPENROUTER_API_KEY", "ANTHROPIC_API_KEY", "VCC_MODEL", "VCC_PROOFREADER", "VCC_FALLBACK", "VCC_LOG"].contains(&name) && std::env::var_os(name).is_none() {
            std::env::set_var(name, bare);
        }
    }
}

/// The key for this model.
pub fn api_key(model: &str) -> Res<String> {
    if is_claude(model) && !CLAUDE.iter().any(|c| c.0 == model) {
        return Err(format!("no price known for {model}, only for {}", CLAUDE.map(|c| c.0).join(", ")));
    }
    let name = if is_claude(model) { "ANTHROPIC_API_KEY" } else { "OPENROUTER_API_KEY" };
    std::env::var(name).ok().filter(|k| !k.is_empty()).ok_or(format!("{name} is not set"))
}

/// Seconds with one digit, for the log.
pub fn tenths(d: Duration) -> f64 {
    (d.as_secs_f64() * 10.0).round() / 10.0
}

/// How often the log says how far a long answer is.
const NEWS: Duration = Duration::from_secs(10);

/// Longest silence in seconds. While a model thinks, its provider sends signs of life.
const SILENCE: u64 = 120;

/// Ask, and put the answer together from the pieces it arrives in, so that a dead connection
/// is noticed. Returns the HTTP status and the answer as it would look in one piece.
fn stream(url: String, headers: Vec<(&'static str, String)>, body: Value) -> Res<(u16, String)> {
    let silence = Duration::from_secs(std::env::var("VCC_SILENCE").ok().and_then(|s| s.parse().ok()).unwrap_or(SILENCE));
    let (send, lines) = mpsc::channel::<Res<(u16, String)>>();
    std::thread::spawn(move || {
        let sent = headers.iter().fold(AGENT.post(&url), |post, (name, value)| post.header(*name, value)).send_json(&body);
        let r = match sent {
            Ok(r) => r,
            Err(e) => return drop(send.send(Err(format!("could not reach the compiler: {e}")))),
        };
        let status = r.status().as_u16();
        for l in BufReader::new(r.into_body().into_reader()).lines() {
            // Nobody listens any more after a silence that was too long.
            if send.send(l.map(|l| (status, l)).map_err(|e| format!("could not read the reply: {e}"))).is_err() {
                return;
            }
        }
    });
    let (mut status, mut plain, mut pieces) = (0, String::new(), Pieces::default());
    let start = Instant::now();
    let mut told = start;
    loop {
        match lines.recv_timeout(silence) {
            Ok(line) => {
                let (code, l) = line?;
                if status == 0 {
                    debug!(status = code, after = tenths(start.elapsed()), "the answer begins");
                }
                status = code;
                if told.elapsed() >= NEWS {
                    told = Instant::now();
                    debug!(thinking = pieces.thinking.len(), written = pieces.text.len(), after = tenths(start.elapsed()), "still answering");
                }
                match l.strip_prefix("data:") {
                    Some(data) => pieces.add(data.trim()),
                    // Comments and names of events, or an answer in one piece.
                    None if l.starts_with(':') || l.starts_with("event:") => {}
                    None => plain += &(l + "\n"),
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(format!("could not read the reply: nothing for {} seconds", silence.as_secs())),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if status == 0 {
        return Err("could not read the reply: it is empty".into());
    }
    match pieces.whole()? {
        // It had begun to answer before it turned out to be too busy.
        Some(v) if v["error"]["type"] == "overloaded_error" => Ok((529, v.to_string())),
        Some(v) => Ok((status, v.to_string())),
        None => Ok((status, plain)),
    }
}

#[derive(Default)]
struct Pieces {
    any: bool,
    text: String,
    thinking: String,
    end: Value,
    usage: serde_json::Map<String, Value>,
    error: Value,
    claude: bool,
}

impl Pieces {
    fn add(&mut self, data: &str) {
        let Ok(v) = serde_json::from_str::<Value>(data) else { return };
        self.any = true;
        self.claude |= v["type"].is_string();
        let choice = &v["choices"][0];
        let text = |a: &Value, b: &Value| a.as_str().or(b.as_str()).unwrap_or("").to_string();
        self.text += &text(&v["delta"]["text"], &choice["delta"]["content"]);
        self.thinking += &text(&v["delta"]["thinking"], &choice["delta"]["reasoning"]);
        for end in [&v["delta"]["stop_reason"], &choice["finish_reason"]] {
            if !end.is_null() {
                self.end = end.clone();
            }
        }
        // Claude counts what went in at the start and what came out at the end.
        for usage in [&v["message"]["usage"], &v["usage"]] {
            for (name, n) in usage.as_object().into_iter().flatten() {
                self.usage.insert(name.clone(), n.clone());
            }
        }
        for error in [&v["error"], &choice["error"]] {
            if !error.is_null() {
                self.error = error.clone();
            }
        }
    }

    fn whole(self) -> Res<Option<Value>> {
        if !self.any {
            return Ok(None);
        }
        if self.end.is_null() && self.error.is_null() {
            return Err("could not read the reply: it stops in the middle".into());
        }
        let mut v = if self.claude {
            json!({"content": [{"thinking": self.thinking}, {"text": self.text}], "stop_reason": self.end})
        } else {
            json!({"choices": [{"message": {"content": self.text, "reasoning": self.thinking}, "finish_reason": self.end}]})
        };
        v["usage"] = self.usage.into();
        v["error"] = self.error;
        Ok(Some(v))
    }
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
    /// Output tokens per call; more after an answer that did not fit.
    pub budget: u32,
    /// Whether to answer without thinking, whatever the effort.
    pub hasty: bool,
}

impl Chat {
    /// A new conversation, perhaps with another model.
    pub fn fresh(&self, model: &str) -> Res<Chat> {
        Ok(Chat { model: model.into(), effort: self.effort.clone(), key: api_key(model)?, messages: vec![], thoughts: vec![], usage: Usage::default(), budget: self.budget, hasty: false })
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

    /// One model call. Its cost counts even if the answer is useless.
    pub fn ask(&mut self) -> Res<String> {
        let claude = is_claude(&self.model);
        let effort = if self.hasty { "none" } else { self.effort.as_str() };
        let provider = if claude { "Anthropic" } else { "OpenRouter" };
        // $VCC_API points the tests at a fake server.
        let url = std::env::var("VCC_API").unwrap_or(if claude { ANTHROPIC } else { OPENROUTER }.into());
        let (headers, body) = if claude {
            let (system, messages): (Vec<&Value>, Vec<&Value>) = self.messages.iter().partition(|m| m["role"] == "system");
            let mut body = json!({
                "model": self.model,
                // The same for every function, so only the first few pay the full price for it.
                "system": [{"type": "text", "text": system.iter().filter_map(|m| m["content"].as_str()).collect::<String>(), "cache_control": {"type": "ephemeral"}}],
                "messages": messages,
                "max_tokens": self.budget,
                "stream": true,
            });
            if effort == "none" {
                body["thinking"] = json!({"type": "disabled"});
            } else {
                body["thinking"] = json!({"type": "adaptive", "display": "summarized"});
                body["output_config"] = json!({"effort": effort});
            }
            (vec![("x-api-key", self.key.clone()), ("anthropic-version", "2023-06-01".into())], body)
        } else {
            let body = json!({
                "model": self.model,
                "messages": self.messages,
                "max_tokens": self.budget,
                "reasoning": {"effort": effort},
                "usage": {"include": true},
                "stream": true,
            });
            (vec![("Authorization", format!("Bearer {}", self.key))], body)
        };
        trace!("question:\n{}", self.messages.last().and_then(|m| m["content"].as_str()).unwrap_or(""));
        let start = Instant::now();
        let (mut wait, mut seen) = (1, 0);
        let (status, reply) = loop {
            let queued = Instant::now();
            Gate::enter();
            debug!(waited = tenths(queued.elapsed()), max_tokens = self.budget, effort, "asking");
            let answer = stream(url.clone(), headers.clone(), body.clone());
            // Too many requests, too much credit set aside for running ones, an overloaded
            // provider or network: come back later.
            let busy = match &answer {
                Ok((status, text)) => [429, 502, 503, 529].contains(status) || *status == 402 && text.contains("in-flight"),
                Err(_) => true,
            };
            let turned_away = busy && answer.is_ok();
            let answers = Gate::leave(turned_away);
            // As long as others get answers, this one's turn will come.
            if turned_away && answers != seen {
                (wait, seen) = (1, answers);
            }
            if busy && wait <= patience() {
                let why = match &answer {
                    Ok((status, _)) => format!("HTTP {status}"),
                    Err(e) => e.clone(),
                };
                if turned_away { debug!(wait, why, "asking again") } else { warn!(wait, why, "asking again") }
                std::thread::sleep(Duration::from_secs(wait));
                wait *= 2;
                continue;
            }
            let (status, text) = answer?;
            let reply: Value = serde_json::from_str(&text).map_err(|_| format!("{provider} sent something that is not JSON (HTTP {status})"))?;
            break (status, reply);
        };
        let u = &reply["usage"];
        let count = |names: &[&str]| names.iter().filter_map(|n| u[*n].as_u64()).sum();
        let (tokens_in, tokens_out) = (count(&["prompt_tokens", "input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"]), count(&["completion_tokens", "output_tokens"]));
        let (cached, caching) = (count(&["cache_read_input_tokens"]), count(&["cache_creation_input_tokens"]));
        let cost = if claude { claude_cost(&self.model, tokens_in, cached, caching, tokens_out) } else { u["cost"].as_f64().unwrap_or(0.0) };
        if u.is_object() {
            self.usage += Usage { calls: 1, tokens_in, tokens_out, cost, seconds: start.elapsed().as_secs_f64() };
        }
        info!(status, tokens_in, cached, tokens_out, cost, seconds = tenths(start.elapsed()), "answered");
        let error = if reply["error"].is_null() { &reply["choices"][0]["error"] } else { &reply["error"] };
        if !error.is_null() || status != 200 {
            return Err(format!("{provider} (HTTP {status}): {}", error["message"].as_str().unwrap_or("unknown error")));
        }
        let (content, thoughts, end) = if claude {
            let all = |kind: &str| reply["content"].as_array().into_iter().flatten().filter_map(|b| b[kind].as_str()).collect::<String>();
            (all("text"), Some(all("thinking")).filter(|t| !t.is_empty()), &reply["stop_reason"])
        } else {
            let choice = &reply["choices"][0];
            let text = |name: &str| choice["message"][name].as_str().map(String::from);
            (text("content").unwrap_or_default(), text("reasoning").filter(|t| !t.is_empty()), &choice["finish_reason"])
        };
        if end == "refusal" {
            return Err(REFUSED.into());
        }
        // Half an answer is no use, also not as part of the conversation.
        if end == "length" || end == "max_tokens" {
            // Thinking again would only use up the largest budget again.
            self.hasty = self.budget == MOST_TOKENS;
            self.budget = self.budget.saturating_mul(4).min(MOST_TOKENS);
            return Err(OUT_OF_TOKENS.into());
        }
        if content.trim().is_empty() {
            return Err(NOTHING.into());
        }
        if let Some(t) = &thoughts {
            trace!("thoughts:\n{t}");
        }
        trace!("answer:\n{content}");
        self.say("assistant", &content);
        if let Some(t) = thoughts {
            self.thoughts.push((self.messages.len() - 1, t));
        }
        Ok(content)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn counts_the_cache() {
        let cost = |model, all, cached, caching, out| (super::claude_cost(model, all, cached, caching, out) * 1e9).round() / 1e9;
        assert_eq!(cost("claude-sonnet-5-6", 3000, 0, 0, 200), 0.008);
        assert_eq!(cost("claude-sonnet-5-6", 3000, 0, 1000, 200), 0.0085);
        assert_eq!(cost("claude-sonnet-5-6", 3000, 1000, 0, 200), 0.0061);
        // What comes from the cache counts for the limit too.
        assert_eq!(cost("claude-haiku-5-5", 100_001, 1000, 0, 0), 0.0495505);
    }
}
