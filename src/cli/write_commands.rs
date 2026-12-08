use crate::api::{ConfirmRequest, FlagRequest, LinkRequest, RestoreRequest};
use crate::cli::output;
use crate::cli::password::prompt_password;
use crate::cli::{Failure, client_failure};
use crate::client::Client;
use crate::ids;
use crate::model::{self, RecordContent};
use crate::repo;

fn current_dir() -> Result<std::path::PathBuf, Failure> {
    std::env::current_dir()
        .map_err(|error| Failure::error(format!("cannot read the current directory: {error}")))
}

fn read_body(body: String) -> Result<String, Failure> {
    if body != "-" {
        return Ok(body);
    }

    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
        .map_err(|error| Failure::error(format!("cannot read the body from stdin: {error}")))?;

    Ok(text)
}

fn parse_time(text: Option<String>) -> Result<Option<jiff::Timestamp>, Failure> {
    match text {
        Some(text) => model::parse_time_input(&text)
            .map(Some)
            .map_err(Failure::error),
        None => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn add(
    client: &Client,
    kind: String,
    title: String,
    body: String,
    aliases: Vec<String>,
    global: bool,
    valid_from: Option<String>,
    valid_until: Option<String>,
) -> Result<(), Failure> {
    let body = read_body(body)?;
    let context = repo::detect(&current_dir()?);
    let scope = if global {
        "global".to_string()
    } else {
        match context.identity {
            Some(identity) => identity,
            None => {
                if let Some(note) = context.note {
                    eprintln!("ck: {note}; record scoped global");
                }

                "global".to_string()
            }
        }
    };
    let content = RecordContent {
        kind,
        title,
        body,
        aliases,
        scope,
        valid_from: parse_time(valid_from)?,
        valid_until: parse_time(valid_until)?,
    };

    let response = client
        .add(&content)
        .map_err(|error| client_failure(error, client.base_url()))?;
    println!(
        "{}",
        output::record_line(&response.record, response.changed)
    );

    Ok(())
}

fn require_id(id: &str) -> Result<(), Failure> {
    if ids::is_valid_id(id) {
        return Ok(());
    }

    Err(Failure::not_found(format!("no record {id}")))
}

pub fn link(client: &Client, id: &str, link_type: &str, target: &str) -> Result<(), Failure> {
    require_id(id)?;
    require_id(target)?;
    let head = client
        .get_record(id, None)
        .map_err(|error| client_failure(error, client.base_url()))?;
    let request = LinkRequest {
        base_version: head.version,
        link_type: link_type.to_string(),
        target: target.to_string(),
    };

    let response = client
        .link(id, &request)
        .map_err(|error| client_failure(error, client.base_url()))?;
    println!(
        "{}",
        output::record_line(&response.record, response.changed)
    );

    Ok(())
}

pub(crate) fn prompt_owner_password(command: &str) -> Result<String, Failure> {
    prompt_password("owner password: ").map_err(|message| {
        Failure::error(format!(
            "{command} needs the owner password typed at a terminal, and {message}; nothing changed"
        ))
    })
}

pub fn confirm(client: &Client, id: &str, note: Option<String>) -> Result<(), Failure> {
    require_id(id)?;
    let head = client
        .get_record(id, None)
        .map_err(|error| client_failure(error, client.base_url()))?;
    let password = prompt_owner_password("confirm")?;
    let request = ConfirmRequest {
        base_version: head.version,
        note,
        owner_password: Some(password),
    };

    let response = client
        .confirm(id, &request)
        .map_err(|error| client_failure(error, client.base_url()))?;
    println!(
        "{}",
        output::record_line(&response.record, response.changed)
    );

    Ok(())
}

pub fn restore(client: &Client, id: &str, version: i64) -> Result<(), Failure> {
    require_id(id)?;
    let head = client
        .get_record(id, None)
        .map_err(|error| client_failure(error, client.base_url()))?;
    if version == head.version {
        return Err(Failure::error(format!(
            "version {version} is the current version of {id}"
        )));
    }
    client
        .get_record(id, Some(version))
        .map_err(|error| client_failure(error, client.base_url()))?;

    let password = prompt_owner_password("restore")?;
    let request = RestoreRequest {
        base_version: head.version,
        version,
        owner_password: Some(password),
    };

    let response = client
        .restore(id, &request)
        .map_err(|error| client_failure(error, client.base_url()))?;
    println!(
        "{}",
        output::record_line(&response.record, response.changed)
    );

    Ok(())
}

pub fn flag(client: &Client, id: &str, note: &str) -> Result<(), Failure> {
    require_id(id)?;
    let head = client
        .get_record(id, None)
        .map_err(|error| client_failure(error, client.base_url()))?;
    let request = FlagRequest {
        base_version: head.version,
        note: note.to_string(),
    };

    let response = client
        .flag(id, &request)
        .map_err(|error| client_failure(error, client.base_url()))?;
    println!(
        "job {} queued: correction of {id} v{}; a worker applies it (ck status shows it)",
        response.job.id, head.version
    );

    Ok(())
}
