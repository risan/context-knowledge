use std::cmp::Reverse;
use std::collections::HashMap;

use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use maud::Markup;
use serde::Deserialize;

use crate::embedding::EngineState;
use crate::model::Status;
use crate::repo;
use crate::server::{AppState, run_store};
use crate::store::web::{DocRecord, DocsStatuses};
use crate::web::auth::WebSession;
use crate::web::topics::{self, SMALL_SCOPE, TopicCache, TopicInput};
use crate::web::view::{DocsGroup, DocsIndexOwner, DocsIndexRepo};
use crate::web::{WebError, html_response, view};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DocsQuery {
    with: Option<String>,
}

fn statuses_of(query: DocsQuery) -> Result<DocsStatuses, WebError> {
    DocsStatuses::parse(query.with.as_deref().filter(|with| !with.is_empty()))
        .ok_or_else(|| WebError::new(StatusCode::BAD_REQUEST, "with must be outdated or archived"))
}

/// Splits the scopes into Global and the repositories grouped under their
/// owner, in name order. The owner is the identity minus its last segment, and
/// a leading `github.com/` is dropped from its label.
fn index_groups(scopes: Vec<(String, i64)>) -> (Option<i64>, Vec<DocsIndexOwner>) {
    let mut global = None;
    let mut owners: Vec<DocsIndexOwner> = Vec::new();
    for (scope, count) in scopes {
        if scope == "global" {
            global = Some(count);

            continue;
        }
        let (owner, name) = scope.rsplit_once('/').unwrap_or(("other", scope.as_str()));
        let label = owner.strip_prefix("github.com/").unwrap_or(owner);
        let repo = DocsIndexRepo {
            name: name.to_string(),
            scope: scope.clone(),
            count,
        };
        match owners.iter_mut().find(|group| group.label == label) {
            Some(group) => group.repos.push(repo),
            None => owners.push(DocsIndexOwner {
                label: label.to_string(),
                repos: vec![repo],
            }),
        }
    }
    owners.sort_by(|left, right| left.label.cmp(&right.label));
    for owner in &mut owners {
        owner
            .repos
            .sort_by(|left, right| left.name.cmp(&right.name));
    }

    (global, owners)
}

pub async fn index(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Query(query): Query<DocsQuery>,
) -> Result<Response, WebError> {
    let statuses = statuses_of(query)?;
    let scopes = run_store(&state, move |store| store.docs_scopes(statuses))
        .await
        .map_err(WebError::from)?;
    let (global, owners) = index_groups(scopes);

    Ok(html_response(
        StatusCode::OK,
        view::layout(
            "Docs",
            &session,
            view::Section::Docs,
            None,
            view::docs_index(global, &owners, statuses),
        ),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grouping {
    Topics,
    Kinds,
}

pub async fn scope_page(
    State(state): State<AppState>,
    Extension(session): Extension<WebSession>,
    Path(scope): Path<String>,
    Query(query): Query<DocsQuery>,
) -> Result<Response, WebError> {
    let statuses = statuses_of(query)?;
    let known = scope == "global" || repo::canonical_identity(&scope).as_deref() == Some(&scope);
    if !known {
        return Err(not_found(&scope));
    }

    let lookup = scope.clone();
    let records = run_store(&state, move |store| {
        let _snapshot = store.read_snapshot()?;
        if !store.scope_has_records(&lookup)? {
            return Ok(None);
        }

        Ok(Some(store.docs_records(&lookup, statuses)?))
    })
    .await
    .map_err(WebError::from)?
    .ok_or_else(|| not_found(&scope))?;

    let grouping = if state.semantic.state() == EngineState::Disabled {
        Grouping::Kinds
    } else {
        Grouping::Topics
    };
    let vectors = match grouping {
        Grouping::Topics => {
            let ids: Vec<String> = records.iter().map(|record| record.id.clone()).collect();

            state.semantic.vectors_for(&ids)
        }
        Grouping::Kinds => HashMap::new(),
    };
    let model = state
        .semantic
        .embedder()
        .map(|embedder| embedder.model_id().to_string())
        .unwrap_or_default();
    let cache = std::sync::Arc::clone(&state.topics);
    // Clustering and rendering every body run off the async workers, with no
    // store or engine lock held.
    let page = tokio::task::spawn_blocking(move || {
        scope_html(
            &session, &scope, statuses, records, vectors, grouping, &model, &cache,
        )
    })
    .await
    .map_err(|error| {
        WebError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("the docs task failed: {error}"),
        )
    })?;

    Ok(html_response(StatusCode::OK, page))
}

fn not_found(scope: &str) -> WebError {
    WebError::new(StatusCode::NOT_FOUND, format!("no docs for {scope}"))
}

const KIND_ORDER: [&str; 5] = ["decision", "gotcha", "procedure", "fact", "preference"];

fn kind_rank(kind: &str) -> usize {
    KIND_ORDER
        .iter()
        .position(|known| *known == kind)
        .unwrap_or(KIND_ORDER.len())
}

/// Kind first, then confirmed before the rest, then the newest.
fn display_order(records: &[DocRecord], members: &mut [usize]) {
    members.sort_by(|left, right| {
        let key = |index: usize| {
            let record = &records[index];

            (
                kind_rank(&record.kind),
                record.kind.as_str(),
                record.status != Status::Confirmed,
                Reverse(record.updated_at),
                record.id.as_str(),
            )
        };

        key(*left).cmp(&key(*right))
    });
}

/// The whole page of one scope: fingerprint, topic cache and clustering on a
/// miss, then every body rendered. Shared by the handler and the timing test.
#[allow(clippy::too_many_arguments)]
pub fn scope_html(
    session: &WebSession,
    scope: &str,
    statuses: DocsStatuses,
    records: Vec<DocRecord>,
    mut vectors: HashMap<String, Vec<f32>>,
    grouping: Grouping,
    model: &str,
    cache: &TopicCache,
) -> Markup {
    let mut groups: Vec<(String, Vec<usize>)> = match grouping {
        Grouping::Kinds => kind_groups(&records),
        Grouping::Topics => {
            let print = topics::fingerprint(
                model,
                records.iter().map(|record| {
                    (
                        record.id.as_str(),
                        record.title.as_str(),
                        record.version,
                        vectors.get(&record.id).map(Vec::as_slice),
                    )
                }),
            );
            let found = cache.get_or_compute((scope.to_string(), statuses), print, || {
                let items: Vec<TopicInput> = records
                    .iter()
                    .map(|record| TopicInput {
                        title: record.title.clone(),
                        vector: vectors.remove(&record.id),
                    })
                    .collect();

                topics::cluster(&items)
            });

            found
                .iter()
                .map(|topic| (topic.label.clone(), topic.members.clone()))
                .collect()
        }
    };
    for (_, members) in &mut groups {
        display_order(&records, members);
    }

    let docs_groups: Vec<DocsGroup<'_>> = groups
        .iter()
        .map(|(label, members)| DocsGroup {
            label,
            records: members.iter().map(|index| &records[*index]).collect(),
        })
        .collect();
    let headings = records.len() >= SMALL_SCOPE;

    view::layout(
        "Docs",
        session,
        view::Section::Docs,
        None,
        view::docs_scope_page(scope, &docs_groups, headings, statuses),
    )
}

/// One group per kind, in kind order; a small scope is one group.
fn kind_groups(records: &[DocRecord]) -> Vec<(String, Vec<usize>)> {
    let mut everything: Vec<usize> = (0..records.len()).collect();
    display_order(records, &mut everything);
    if records.len() < SMALL_SCOPE {
        return vec![(String::new(), everything)];
    }

    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for index in everything {
        let kind = &records[index].kind;
        match groups.last_mut() {
            Some((label, members)) if label == kind => members.push(index),
            _ => groups.push((kind.clone(), vec![index])),
        }
    }

    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_groups_by_owner_in_name_order() {
        let scopes = [
            ("github.com/zed/tool", 1),
            ("global", 9),
            ("gitlab.com/acme/x", 2),
            ("github.com/acme/web", 3),
            ("github.com/acme/api", 4),
        ]
        .map(|(scope, count)| (scope.to_string(), count))
        .to_vec();

        let (global, owners) = index_groups(scopes);

        assert_eq!(global, Some(9));
        let labels: Vec<&str> = owners.iter().map(|owner| owner.label.as_str()).collect();
        assert_eq!(labels, vec!["acme", "gitlab.com/acme", "zed"]);
        let names: Vec<&str> = owners[0]
            .repos
            .iter()
            .map(|repo| repo.name.as_str())
            .collect();
        assert_eq!(names, vec!["api", "web"]);
    }
}
