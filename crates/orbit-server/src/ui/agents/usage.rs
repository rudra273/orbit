//! Keep only numeric provider disclosures. Thread totals and turn totals must not be added.
use super::*;

fn report(provider: Provider, payload: &Value) -> Option<String> {
    let usage = &payload["usage"];
    let (scope, input, output, total, cost) = match provider {
        Provider::Claude => (
            "Turn",
            &usage["input_tokens"],
            &usage["output_tokens"],
            &usage["total_tokens"],
            &payload["total_cost_usd"],
        ),
        Provider::Codex => {
            let t = &payload["tokenUsage"]["total"];
            (
                "Thread",
                &t["inputTokens"],
                &t["outputTokens"],
                &t["totalTokens"],
                &Value::Null,
            )
        }
        Provider::Antigravity => (
            "Turn",
            &usage["inputTokens"],
            &usage["outputTokens"],
            &usage["totalTokens"],
            &Value::Null,
        ),
    };
    let mut parts = vec![];
    for (label, value) in [("input", input), ("output", output), ("total tokens", total)] {
        if let Some(n) = value.as_u64() {
            parts.push(format!("{n} {label}"));
        }
    }
    if let Some(usd) = cost.as_f64().filter(|v| v.is_finite() && *v >= 0.) {
        parts.push(format!("USD {usd:.4}"));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("{scope} · {}", parts.join(" · ")))
}

impl Agents {
    pub(super) fn usage(&self, chat: &Chat, payload: &Value) {
        if let Some(text) = report(chat.provider, payload) {
            self.update(chat.run, |c, _| {
                c.add("Usage", &text, Some(format!("usage-{}", chat.run)))
            });
        }
    }
}

impl Chat {
    pub(super) fn reported_usage(&self) -> Option<&str> {
        self.events
            .iter()
            .rev()
            .take_while(|e| e.kind != "You")
            .find(|e| e.kind == "Usage")
            .map(|e| e.text.as_str())
    }
}

#[test]
fn only_numeric_provider_disclosures_are_displayed() {
    assert_eq!(
        report(
            Provider::Claude,
            &json!({"usage":{"input_tokens":5,"output_tokens":"bad"},"total_cost_usd":0.021})
        )
        .unwrap(),
        "Turn · 5 input · USD 0.0210"
    );
    assert_eq!(
        report(Provider::Codex, &json!({"tokenUsage":{"total":{"totalTokens":45}}})).unwrap(),
        "Thread · 45 total tokens"
    );
    assert!(report(Provider::Antigravity, &json!({})).is_none());
}
