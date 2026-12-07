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

pub fn run_step(
    provider: &ProviderConfig,
    step: &ClaimedStep,
    job_dir: Option<&Path>,
) -> Result<String, String> {
    let result = check_ready(provider).and_then(|()| match provider.kind {
        ProviderKind::Deepseek | ProviderKind::OpencodeGo => http::run(provider, step),
        ProviderKind::Claude | ProviderKind::Codex => cli::run(provider, step, job_dir),
    });

    result.map_err(|error| format!("provider {}: {}", provider.name, redact(&error, provider)))
}
