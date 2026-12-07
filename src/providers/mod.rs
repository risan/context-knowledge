pub mod cli;
pub mod http;

use std::path::Path;

use crate::api::ClaimedStep;
use crate::config::{ProviderConfig, ProviderKind};

/// Every occurrence of the provider's API key becomes `[redacted]` before the
/// text leaves the worker.
pub fn redact(text: &str, provider: &ProviderConfig) -> String {
    match &provider.api_key {
        Some(key) if !key.is_empty() => text.replace(key, "[redacted]"),
        _ => text.to_string(),
    }
}

/// Fails closed when a provider's environment could give the model
/// instructions ck did not prepare.
pub fn check_ready(provider: &ProviderConfig) -> Result<(), String> {
    match provider.kind {
        ProviderKind::Codex => cli::check_codex_home(provider),
        _ => Ok(()),
    }
}

/// An answer that echoes the API key never reaches the server: it would land in
/// a summary, a record or a stored error.
fn refuse_key_echo(output: String, provider: &ProviderConfig) -> Result<String, String> {
    match &provider.api_key {
        Some(key)
            if !key.is_empty()
                && (output.contains(key.as_str()) || decoded_contains(&output, key)) =>
        {
            Err("the answer contains the provider's API key".to_string())
        }
        _ => Ok(output),
    }
}

/// The server stores the decoded JSON (`\u0073k-..` is `sk-..`), so the check
/// also looks at the answer as the server will read it.
fn decoded_contains(output: &str, key: &str) -> bool {
    crate::extract::output::json_object_of(output)
        .ok()
        .and_then(|object| serde_json::to_string(&object).ok())
        .is_some_and(|decoded| decoded.contains(key))
}

pub fn run_step(
    provider: &ProviderConfig,
    step: &ClaimedStep,
    job_dir: Option<&Path>,
) -> Result<String, String> {
    let result = check_ready(provider)
        .and_then(|()| match provider.kind {
            ProviderKind::Deepseek | ProviderKind::OpencodeGo => http::run(provider, step),
            ProviderKind::Claude | ProviderKind::Codex => cli::run(provider, step, job_dir),
        })
        .and_then(|output| refuse_key_echo(output, provider));

    result.map_err(|error| format!("provider {}: {}", provider.name, redact(&error, provider)))
}
