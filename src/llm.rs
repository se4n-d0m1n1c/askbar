use crate::config::{Kind, Profile};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

/// One parsed SSE `data:` payload.
#[derive(Debug, PartialEq)]
pub enum Event {
    Text(String),
    Done,
    Error(String),
    Skip,
}

pub fn endpoint(p: &Profile) -> String {
    let base = p.base_url.trim_end_matches('/');
    match p.kind {
        Kind::Openai => format!("{base}/chat/completions"),
        Kind::Anthropic => format!("{base}/messages"),
    }
}

pub const ANTHROPIC_VERSION: &str = "2026-10-21";

// Answers are meant to be short; this is a deliberate cap, not a guess.
const DEFAULT_MAX_TOKENS: u32 = 1024;

pub fn body(p: &Profile, system: &str, question: &str) -> Value {
    let mut b = base_body(p, system, question);
    if let (Some(extra), Some(obj)) = (&p.extra, b.as_object_mut()) {
        for (k, v) in extra {
            if let Ok(v) = serde_json::to_value(v) {
                obj.insert(k.clone(), v);
            }
        }
    }
    b
}

fn base_body(p: &Profile, system: &str, question: &str) -> Value {
    let max_tokens = p.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS);
    match p.kind {
        Kind::Openai => {
            let mut b = json!({
                "model": p.model,
                "stream": true,
                "max_tokens": max_tokens,
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": question}
                ]
            });
            if let Some(t) = p.temperature {
                b["temperature"] = json!(t);
            }
            b
        }
        // No sampling params: API version 2026-10-21 rejects them.
        Kind::Anthropic => json!({
            "model": p.model,
            "stream": true,
            "max_tokens": max_tokens,
            "system": system,
            "messages": [{"role": "user", "content": question}],
            "thinking": {"type": if p.thinking { "adaptive" } else { "disabled" }},
            "output_config": {"effort": p.effort.as_deref().unwrap_or("low")}
        }),
    }
}

/// Bearer token from `auth_cmd`, if set.
fn run_auth_cmd(cmd: &str) -> Result<String, String> {
    let out = std::process::Command::new("sh")
        .args(["-c", cmd])
        .output()
        .map_err(|e| format!("auth_cmd: {e}"))?;
    let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || tok.is_empty() {
        return Err("auth_cmd failed (signed in?)".into());
    }
    Ok(tok)
}

pub fn headers(p: &Profile) -> Result<Vec<(&'static str, String)>, String> {
    let bearer = match &p.auth_cmd {
        Some(cmd) => Some(run_auth_cmd(cmd)?),
        None => None,
    };
    Ok(build_headers(p.kind, &p.key(), bearer))
}

pub fn build_headers(kind: Kind, key: &str, bearer: Option<String>) -> Vec<(&'static str, String)> {
    let mut h = vec![("content-type", "application/json".to_string())];
    if kind == Kind::Anthropic {
        h.push(("anthropic-version", ANTHROPIC_VERSION.into()));
    }
    match (bearer, kind) {
        (Some(t), _) => h.push(("authorization", format!("Bearer {t}"))),
        (None, Kind::Anthropic) => h.push(("x-api-key", key.to_string())),
        (None, Kind::Openai) if !key.is_empty() => h.push(("authorization", format!("Bearer {key}"))),
        (None, Kind::Openai) => {}
    }
    h
}

/// Parse the payload of one `data:` line.
pub fn parse_data(kind: Kind, data: &str) -> Event {
    let data = data.trim();
    if data == "[DONE]" {
        return Event::Done;
    }
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return Event::Skip;
    };
    if let Some(e) = v.get("error") {
        return Event::Error(error_text(e));
    }
    match kind {
        Kind::Openai => match v.pointer("/choices/0/delta/content").and_then(Value::as_str) {
            Some(s) if !s.is_empty() => Event::Text(s.to_string()),
            _ => Event::Skip,
        },
        Kind::Anthropic => match v.get("type").and_then(Value::as_str) {
            Some("content_block_delta") => match v.pointer("/delta/text").and_then(Value::as_str) {
                Some(s) => Event::Text(s.to_string()),
                None => Event::Skip,
            },
            Some("message_delta") if v.pointer("/delta/stop_reason").and_then(Value::as_str) == Some("refusal") => {
                Event::Error("declined".into())
            }
            Some("message_stop") => Event::Done,
            _ => Event::Skip,
        },
    }
}

fn error_text(e: &Value) -> String {
    e.get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| e.as_str().map(str::to_string))
        .unwrap_or_else(|| e.to_string())
}

/// Pull a readable message out of an HTTP error body.
pub fn http_error(status: u16, body: &str) -> String {
    let msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").map(error_text).or_else(|| v.get("message").and_then(Value::as_str).map(str::to_string)))
        .unwrap_or_else(|| body.trim().chars().take(160).collect());
    if msg.contains("credit balance is too low") {
        return "no API credits".into();
    }
    if msg.is_empty() { format!("HTTP {status}") } else { format!("{status}: {msg}") }
}

/// Stream an answer. `on_text` returns false to stop early.
pub fn ask(p: &Profile, system: &str, question: &str, mut on_text: impl FnMut(&str) -> bool) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_recv_body(Some(Duration::from_secs(120)))
        .build()
        .into();
    let mut req = agent.post(&endpoint(p));
    for (k, v) in headers(p)? {
        req = req.header(k, &v);
    }
    let resp = req.send(body(p, system, question).to_string()).map_err(short_net_error)?;
    let status = resp.status().as_u16();
    let mut reader = resp.into_body().into_reader();
    if status >= 400 {
        let mut s = String::new();
        let _ = reader.read_to_string(&mut s);
        return Err(http_error(status, &s));
    }
    for line in BufReader::new(reader).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let Some(data) = line.strip_prefix("data:") else { continue };
        match parse_data(p.kind, data) {
            Event::Text(t) => {
                if !on_text(&t) {
                    return Ok(());
                }
            }
            Event::Done => return Ok(()),
            Event::Error(e) => return Err(e),
            Event::Skip => {}
        }
    }
    Ok(())
}

fn short_net_error(e: ureq::Error) -> String {
    let s = e.to_string();
    if s.contains("onnection refused") {
        "connection refused".into()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prof(kind: Kind) -> Profile {
        Profile {
            kind,
            base_url: "http://x/v1/".into(),
            model: "m".into(),
            api_key: "k".into(),
            api_key_env: None,
            auth_cmd: None,
            max_tokens: None,
            temperature: Some(0.1),
            effort: None,
            thinking: false,
            extra: None,
        }
    }

    #[test]
    fn endpoints() {
        assert_eq!(endpoint(&prof(Kind::Openai)), "http://x/v1/chat/completions");
        assert_eq!(endpoint(&prof(Kind::Anthropic)), "http://x/v1/messages");
    }

    #[test]
    fn openai_body_has_system_message() {
        let b = body(&prof(Kind::Openai), "sys", "q");
        assert_eq!(b["messages"][0]["role"], "system");
        assert_eq!(b["messages"][1]["content"], "q");
        assert_eq!(b["stream"], true);
        assert!((b["temperature"].as_f64().unwrap() - 0.1).abs() < 1e-6);
    }

    #[test]
    fn anthropic_body_uses_top_level_system() {
        let b = body(&prof(Kind::Anthropic), "sys", "q");
        assert_eq!(b["system"], "sys");
        assert_eq!(b["messages"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn anthropic_body_is_fast_by_default_and_has_no_sampling_params() {
        let b = body(&prof(Kind::Anthropic), "sys", "q");
        assert!(b.get("temperature").is_none());
        assert_eq!(b["thinking"]["type"], "disabled");
        assert_eq!(b["output_config"]["effort"], "low");
        let mut p = prof(Kind::Anthropic);
        p.thinking = true;
        p.effort = Some("medium".into());
        let b = body(&p, "sys", "q");
        assert_eq!(b["thinking"]["type"], "adaptive");
        assert_eq!(b["output_config"]["effort"], "medium");
    }

    #[test]
    fn extra_fields_are_merged_into_the_body() {
        let mut p = prof(Kind::Openai);
        p.extra = Some(toml::from_str("reasoning = { enabled = false }\nmax_tokens = 50").unwrap());
        let b = body(&p, "sys", "q");
        assert_eq!(b["reasoning"]["enabled"], false);
        assert_eq!(b["max_tokens"], 50);
        assert_eq!(b["model"], "m");
    }

    #[test]
    fn anthropic_headers() {
        let h = build_headers(Kind::Anthropic, "k", None);
        assert!(h.contains(&("x-api-key", "k".into())));
        assert!(h.contains(&("anthropic-version", "2026-10-21".into())));
        let h = build_headers(Kind::Anthropic, "", Some("tok".into()));
        assert!(h.contains(&("authorization", "Bearer tok".into())));
        assert!(h.iter().all(|(k, _)| *k != "x-api-key"));
    }

    #[test]
    fn auth_cmd_output_is_the_token() {
        let mut p = prof(Kind::Anthropic);
        p.auth_cmd = Some("echo ' tok123 '".into());
        assert!(headers(&p).unwrap().contains(&("authorization", "Bearer tok123".into())));
        p.auth_cmd = Some("exit 1".into());
        assert!(headers(&p).is_err());
    }

    #[test]
    fn openai_key_is_optional() {
        assert!(build_headers(Kind::Openai, "", None).iter().all(|(k, _)| *k != "authorization"));
        assert!(build_headers(Kind::Openai, "k", None).contains(&("authorization", "Bearer k".into())));
    }

    #[test]
    fn parses_openai_stream() {
        let k = Kind::Openai;
        assert_eq!(parse_data(k, r#" {"choices":[{"delta":{"content":"ls"}}]}"#), Event::Text("ls".into()));
        assert_eq!(parse_data(k, r#"{"choices":[{"delta":{"role":"assistant"}}]}"#), Event::Skip);
        assert_eq!(parse_data(k, " [DONE]"), Event::Done);
        assert_eq!(parse_data(k, r#"{"error":{"message":"bad model"}}"#), Event::Error("bad model".into()));
    }

    #[test]
    fn parses_anthropic_stream() {
        let k = Kind::Anthropic;
        assert_eq!(
            parse_data(k, r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}"#),
            Event::Text("hi".into())
        );
        assert_eq!(parse_data(k, r#"{"type":"message_stop"}"#), Event::Done);
        assert_eq!(parse_data(k, r#"{"type":"ping"}"#), Event::Skip);
        assert_eq!(
            parse_data(k, r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}}"#),
            Event::Skip
        );
        assert_eq!(
            parse_data(k, r#"{"type":"message_delta","delta":{"stop_reason":"refusal"}}"#),
            Event::Error("declined".into())
        );
        assert_eq!(parse_data(k, r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#), Event::Skip);
    }

    #[test]
    fn http_errors_are_readable() {
        assert_eq!(http_error(401, r#"{"error":{"message":"invalid key"}}"#), "401: invalid key");
        assert_eq!(http_error(404, r#"{"error":"model not found"}"#), "404: model not found");
        assert_eq!(http_error(502, ""), "HTTP 502");
        assert_eq!(
            http_error(400, r#"{"error":{"message":"Your credit balance is too low to access the Anthropic API."}}"#),
            "no API credits"
        );
    }
}
