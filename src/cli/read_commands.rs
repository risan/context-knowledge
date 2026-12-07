use serde_json::json;

use crate::api::SearchQuery;
use crate::cli::output;
use crate::cli::{Failure, client_failure};
use crate::client::Client;
use crate::ids;
use crate::repo;

fn current_dir() -> Result<std::path::PathBuf, Failure> {
    std::env::current_dir()
        .map_err(|error| Failure::error(format!("cannot read the current directory: {error}")))
}

pub fn status(client: &Client, json: bool) -> Result<(), Failure> {
    let status = client
        .status()
        .map_err(|error| client_failure(error, client.base_url()))?;

    if json {
        let body = json!({
            "server": client.base_url(),
            "reachable": true,
            "server_version": status.server_version,
            "client_version": env!("CARGO_PKG_VERSION"),
            "device": status.device,
            "records": status.records,
            "collection": status.collection,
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
        .get_record(id, version)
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
