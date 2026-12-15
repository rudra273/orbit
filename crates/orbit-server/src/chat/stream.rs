//! Decode Ollama NDJSON and OpenRouter server-sent events independently of HTTP chunk boundaries.
use super::Provider;
use anyhow::{Result, ensure};
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Answer {
    text: String,
    limited: Option<bool>,
}

impl Answer {
    fn line(&mut self, provider: Provider, bytes: &[u8]) -> Result<()> {
        let line = std::str::from_utf8(bytes)?.trim();
        if line.is_empty() || line.starts_with(':') {
            return Ok(());
        }
        let data = match provider {
            Provider::Ollama => line,
            Provider::OpenRouter => {
                let Some(data) = line.strip_prefix("data:") else {
                    return Ok(());
                };
                let data = data.trim();
                if data == "[DONE]" {
                    ensure!(self.limited.is_some(), "missing completion reason");
                    return Ok(());
                }
                data
            }
        };
        let event: Value = serde_json::from_str(data)?;
        ensure!(event["error"].is_null(), "provider error");
        let delta = match provider {
            Provider::Ollama => {
                if event["done"] == true {
                    self.limited = Some(event["done_reason"] == "length");
                }
                &event["message"]["content"]
            }
            Provider::OpenRouter => {
                let choice = &event["choices"][0];
                ensure!(choice["error"].is_null(), "provider interrupted generation");
                if let Some(reason) = choice["finish_reason"].as_str() {
                    ensure!(matches!(reason, "stop" | "length"), "incomplete response");
                    self.limited = Some(reason == "length");
                }
                &choice["delta"]["content"]
            }
        };
        if let Some(part) = delta.as_str() {
            ensure!(
                self.text.len() + part.len() <= 65536 && !part.contains('\0'),
                "invalid response"
            );
            self.text.push_str(part);
        }
        Ok(())
    }
}

pub(super) async fn read(
    mut response: reqwest::Response,
    provider: Provider,
    mut preview: impl FnMut(&str),
) -> Result<(String, bool)> {
    let mut answer = Answer::default();
    let mut pending = Vec::new();
    let mut last = None::<Instant>;
    while let Some(chunk) = response.chunk().await? {
        let before = answer.text.len();
        for segment in chunk.split_inclusive(|b| *b == b'\n') {
            ensure!(pending.len() + segment.len() <= 1024 * 1024, "oversize event");
            pending.extend_from_slice(segment);
            if pending.ends_with(b"\n") {
                answer.line(provider, &pending)?;
                pending.clear();
            }
        }
        if answer.text.len() > before && last.is_none_or(|t| t.elapsed() >= Duration::from_millis(80)) {
            preview(&answer.text);
            last = Some(Instant::now());
        }
        if answer.limited.is_some() {
            break;
        }
    }
    if !pending.is_empty() && answer.limited.is_none() {
        answer.line(provider, &pending)?;
    }
    let limited = answer.limited.ok_or_else(|| anyhow::anyhow!("stream ended early"))?;
    Ok((answer.text, limited))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separates_reasoning_from_answers_and_rejects_errors() {
        let mut a = Answer::default();
        for line in [
            r#": keepalive"#,
            r#"data: {"choices":[{"delta":{"reasoning":"hidden"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"hello"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"!"},"finish_reason":"length"}]}"#,
        ] {
            a.line(Provider::OpenRouter, line.as_bytes()).unwrap();
        }
        assert_eq!(a.text, "hello!");
        assert_eq!(a.limited, Some(true));
        assert!(Answer::default().line(Provider::OpenRouter, b"data: [DONE]").is_err());
        assert!(a.line(Provider::Ollama, br#"{"error":"failed"}"#).is_err());
    }
}
