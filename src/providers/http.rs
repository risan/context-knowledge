use std::time::Duration;

use serde_json::{Value, json};

use crate::api::{ClaimedStep, FailureKind, TokenUsage};
use crate::config::{ProviderConfig, ProviderKind};
use crate::providers::ProviderReply;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_LIMIT: u64 = 8 * 1024 * 1024;

fn error_message(status: u16, text: &str) -> String {
    let parsed: Option<Value> = serde_json::from_str(text).ok();
    let message = parsed
        .as_ref()
        .and_then(|value| value["error"]["message"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| text.chars().take(300).collect());

    format!("HTTP {status}: {message}")
}

/// Prompt and output token counts of a chat completion body; `None` without
/// a `usage` object.
fn usage_of(value: &Value) -> Option<TokenUsage> {
    let usage = value.get("usage").filter(|usage| usage.is_object())?;
    let count = |value: &Value| value.as_u64().unwrap_or(0);
    let cached = usage
        .get("prompt_cache_hit_tokens")
        .or_else(|| usage.pointer("/prompt_tokens_details/cached_tokens"))
        .map(count)
        .unwrap_or(0);

    Some(TokenUsage {
        input_tokens: count(&usage["prompt_tokens"]),
        cached_input_tokens: cached,
        output_tokens: count(&usage["completion_tokens"]),
    })
}

fn failed(error: String) -> ProviderReply {
    ProviderReply {
        result: Err(error),
        usage: None,
        answered: Some(false),
        kind: None,
    }
}

/// Anthropic answers an exhausted spend limit or balance with HTTP 400, not
/// 402; ck pauses the provider for it the same way.
fn anthropic_out_of_credit(status: u16, body: &str) -> bool {
    status == 400
        && (body.contains("reached your specified API usage limits")
            || body.contains("credit balance is too low"))
}

pub fn run(provider: &ProviderConfig, step: &ClaimedStep) -> ProviderReply {
    let Some(base_url) = provider.base_url.as_deref() else {
        return failed("no base_url configured".to_string());
    };
    let Some(api_key) = provider.api_key.as_deref() else {
        return failed("no api_key configured".to_string());
    };
    let url = format!("{base_url}/chat/completions");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .http_status_as_error(false)
        .max_redirects(0)
        .proxy(None)
        .build()
        .into();

    let mut body = json!({
        "model": provider.model,
        "messages": [
            {"role": "system", "content": step.system},
            {"role": "user", "content": step.prompt},
        ],
        "stream": false,
    });
    if provider.json_mode {
        body["response_format"] = json!({"type": "json_object"});
    }
    if let Some(max_tokens) = provider.max_output_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    // Config load keeps `model`, `messages` and `stream` out of `extra_body`.
    if let Some(extra) = &provider.extra_body
        && let Some(object) = body.as_object_mut()
    {
        object.extend(
            extra
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }

    let mut request = agent
        .post(&url)
        .header("Authorization", &format!("Bearer {api_key}"))
        .header("User-Agent", &format!("ck/{}", env!("CARGO_PKG_VERSION")));
    if provider.kind == ProviderKind::OpencodeGo {
        request = request.header("x-opencode-session", &format!("ck-job-{}", step.job));
    }
    let result = request
        .config()
        .timeout_global(Some(Duration::from_secs(step.timeout_secs)))
        .build()
        .send_json(&body);

    let mut response = match result {
        Ok(response) => response,
        Err(ureq::Error::Timeout(_)) => {
            return failed(format!("timed out after {} s", step.timeout_secs));
        }
        Err(error) => return failed(error.to_string()),
    };
    let status = response.status().as_u16();
    // The status alone says out of credit, even when the body cannot be read.
    let not_answered = |error: String| {
        let mut reply = failed(error);
        if status == 402 {
            reply.kind = Some(FailureKind::OutOfCredit);
        }

        reply
    };
    let text = match response
        .body_mut()
        .with_config()
        .limit(RESPONSE_LIMIT + 1)
        .read_to_string()
    {
        Ok(text) => text,
        Err(error) if error.to_string().contains("larger than request limit") => {
            return not_answered("response larger than 8 MiB".to_string());
        }
        Err(error) => return not_answered(error.to_string()),
    };
    if text.len() as u64 > RESPONSE_LIMIT {
        return not_answered("response larger than 8 MiB".to_string());
    }
    if !(200..300).contains(&status) {
        let mut reply = not_answered(error_message(status, &text));
        if provider.kind == ProviderKind::Anthropic && anthropic_out_of_credit(status, &text) {
            reply.kind = Some(FailureKind::OutOfCredit);
        }

        return reply;
    }

    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            return ProviderReply {
                result: Err(format!("response is not JSON: {error}")),
                usage: None,
                answered: Some(true),
                kind: None,
            };
        }
    };
    let mut reply = ProviderReply {
        result: Err(String::new()),
        usage: usage_of(&value),
        answered: Some(true),
        kind: None,
    };
    let choice = &value["choices"][0];
    match choice["finish_reason"].as_str() {
        Some("insufficient_system_resource") => {
            reply.result = Err("provider interrupted the answer".to_string());

            return reply;
        }
        Some("length") => {
            reply.result = Err("output truncated (finish_reason length)".to_string());
            reply.kind = Some(FailureKind::Truncated);

            return reply;
        }
        _ => {}
    }
    reply.result = choice["message"]["content"]
        .as_str()
        .filter(|content| !content.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| "empty response".to_string());

    reply
}
