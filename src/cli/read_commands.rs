use serde_json::json;

use crate::api::{CollectRunReport, SearchQuery};
use crate::cli::output;
use crate::cli::{Failure, client_failure};
use crate::client::Client;
use crate::ids;
use crate::repo;

fn current_dir() -> Result<std::path::PathBuf, Failure> {
    std::env::current_dir()
        .map_err(|error| Failure::error(format!("cannot read the current directory: {error}")))
}

pub fn status(
    client: &Client,
    json: bool,
    local_run: Option<(CollectRunReport, Option<String>)>,
) -> Result<(), Failure> {
    let status = client
        .status()
        .map_err(|error| client_failure(error, client.base_url()))?;

    if json {
        let mut collection = serde_json::to_value(&status.collection).expect("a JSON body");
        collection["local_run"] = match &local_run {
            Some((report, delivery_error)) => {
                let mut value = serde_json::to_value(report).expect("a JSON body");
                value["delivery_error"] = json!(delivery_error);

                value
            }
            None => json!(null),
        };
        let body = json!({
            "server": client.base_url(),
            "reachable": true,
            "server_version": status.server_version,
            "client_version": env!("CARGO_PKG_VERSION"),
            "device": status.device,
            "records": status.records,
            "collection": collection,
            "jobs": status.jobs,
            "embedding": status.embedding,
            "usage": status.usage,
            "process": status.process,
            "schedules": status.schedules,
            "consolidation": status.consolidation,
        });
        println!("{}", serde_json::to_string(&body).expect("a JSON body"));

        return Ok(());
    }

    println!(
        "{}",
        output::status_text(client.base_url(), &status, env!("CARGO_PKG_VERSION"))
    );
    print!(
        "{}",
        output::collection_text(&status.collection, crate::model::now())
    );
    print!("{}", output::jobs_text(&status.jobs));
    print!("{}", output::schedules_text(&status.schedules));
    if let Some(consolidation) = &status.consolidation {
        print!("{}", output::consolidation_text(consolidation));
    }
    if let Some(embedding) = &status.embedding {
        println!("{}", output::embedding_text(embedding));
    }
    if let Some(usage) = &status.usage {
        print!("{}", output::usage_text(usage));
    }
    if let Some(process) = &status.process {
        println!("{}", output::process_text(process));
    }
    if let Some((report, delivery_error)) = local_run {
        let mut line = format!(
            "collect (this machine): last run {} {}",
            report.finished_at,
            report.result.as_str()
        );
        if let Some(error) = report.errors.first() {
            line.push_str(&format!(": {error}"));
        }
        match delivery_error {
            Some(error) => line.push_str(&format!("; not reported to the server: {error}")),
            None => line.push_str("; not reported to the server"),
        }
        println!("{line}");
    }

    Ok(())
}

pub fn search(
    client: &Client,
    words: Vec<String>,
    limit: Option<usize>,
    all_repos: bool,
    history: bool,
    json: bool,
) -> Result<(), Failure> {
    let query = words.join(" ");
    let context = repo::detect(&current_dir()?);
    if let (false, false, Some(note)) = (json, all_repos, &context.note) {
        eprintln!("ck: {note}; showing global records only");
    }

    let params = SearchQuery {
        q: query.clone(),
        repo: context.identity,
        all_repos,
        history,
        semantic: true,
        limit,
    };
    let response = client
        .search(&params)
        .map_err(|error| client_failure(error, client.base_url()))?;

    if json {
        let mut body = serde_json::to_value(&response).expect("a JSON body");
        body["repo_note"] = json!(context.note);
        println!("{}", serde_json::to_string(&body).expect("a JSON body"));
    } else {
        for hit in &response.results {
            println!("{}", output::search_line(hit));
        }
    }

    if response.results.is_empty() {
        return Err(Failure::not_found(format!("no results for \"{query}\"")));
    }

    Ok(())
}

pub fn get(client: &Client, id: &str, version: Option<i64>, json: bool) -> Result<(), Failure> {
    if !ids::is_valid_id(id) {
        return Err(Failure::not_found(format!("no record {id}")));
    }

    let view = client
        .retrieve_record(id, version)
        .map_err(|error| client_failure(error, client.base_url()))?;

    if json {
        println!("{}", serde_json::to_string(&view).expect("a JSON body"));
    } else {
        println!("{}", output::record_text(&view));
    }

    Ok(())
}

pub fn related(client: &Client, id: &str, json: bool) -> Result<(), Failure> {
    if !ids::is_valid_id(id) {
        return Err(Failure::not_found(format!("no record {id}")));
    }

    let response = client
        .related(id)
        .map_err(|error| client_failure(error, client.base_url()))?;

    if json {
        println!("{}", serde_json::to_string(&response).expect("a JSON body"));
    } else {
        for item in &response.related {
            println!("{}", output::related_line(item));
        }
    }

    if response.related.is_empty() {
        return Err(Failure::not_found(format!("no related records for {id}")));
    }

    Ok(())
}
