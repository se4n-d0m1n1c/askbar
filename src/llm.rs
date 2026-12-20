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

pub fn body(p: &Profile, system: &str, question: &str) -> Value {
    let max_tokens = p.max_tokens.unwrap_or(600);
    let mut b = match p.kind {
        Kind::Openai => json!({
            "model": p.model,
            "stream": true,
            "max_tokens": max_tokens,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": question}
            ]
        }),
        Kind::Anthropic => json!({
            "model": p.model,
            "stream": true,
            "max_tokens": max_tokens,
            "system": system,
            "messages": [{"role": "user", "content": question}]
        }),
    };
    if let Some(t) = p.temperature {
        b["temperature"] = json!(t);
    }
    b
}

pub fn headers(p: &Profile) -> Vec<(&'static str, String)> {
    let key = p.key();
    let mut h = vec![("content-type", "application/json".to_string())];
    match p.kind {
        Kind::Openai => {
            if !key.is_empty() {
                h.push(("authorization", format!("Bearer {key}")));
            }
        }
        Kind::Anthropic => {
            h.push(("x-api-key", key));
            h.push(("anthropic-version", "2023-06-01".into()));
        }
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
    for (k, v) in headers(p) {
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
            max_tokens: None,
            temperature: Some(0.1),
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
    fn openai_key_is_optional() {
        let mut p = prof(Kind::Openai);
        p.api_key.clear();
        assert!(headers(&p).iter().all(|(k, _)| *k != "authorization"));
        assert!(headers(&prof(Kind::Openai)).contains(&("authorization", "Bearer k".into())));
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
    }

    #[test]
    fn http_errors_are_readable() {
        assert_eq!(http_error(401, r#"{"error":{"message":"invalid key"}}"#), "401: invalid key");
        assert_eq!(http_error(404, r#"{"error":"model not found"}"#), "404: model not found");
        assert_eq!(http_error(502, ""), "HTTP 502");
    }
}
