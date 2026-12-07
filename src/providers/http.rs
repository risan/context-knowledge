use std::time::Duration;

use serde_json::{Value, json};

use crate::api::ClaimedStep;
use crate::config::{ProviderConfig, ProviderKind};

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

pub fn run(provider: &ProviderConfig, step: &ClaimedStep) -> Result<String, String> {
    let base_url = provider
        .base_url
        .as_deref()
        .ok_or_else(|| "no base_url configured".to_string())?;
    let api_key = provider
        .api_key
        .as_deref()
        .ok_or_else(|| "no api_key configured".to_string())?;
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
            return Err(format!("timed out after {} s", step.timeout_secs));
        }
        Err(error) => return Err(error.to_string()),
    };
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .with_config()
        .limit(RESPONSE_LIMIT + 1)
        .read_to_string()
        .map_err(|error| {
            if error.to_string().contains("larger than request limit") {
                "response larger than 8 MiB".to_string()
            } else {
                error.to_string()
            }
        })?;
    if text.len() as u64 > RESPONSE_LIMIT {
        return Err("response larger than 8 MiB".to_string());
    }
    if !(200..300).contains(&status) {
        return Err(error_message(status, &text));
    }

    let value: Value =
        serde_json::from_str(&text).map_err(|error| format!("response is not JSON: {error}"))?;
    let choice = &value["choices"][0];
    match choice["finish_reason"].as_str() {
        Some("insufficient_system_resource") => {
            return Err("provider interrupted the answer".to_string());
        }
        Some("length") => {
            return Err("output truncated (finish_reason length)".to_string());
        }
        _ => {}
    }
    let content = choice["message"]["content"]
        .as_str()
        .filter(|content| !content.trim().is_empty())
        .ok_or_else(|| "empty response".to_string())?;

    Ok(content.to_string())
}
