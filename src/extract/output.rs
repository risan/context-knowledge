use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use serde_json::Value;

use crate::extract::prompt::cut_summary;
use crate::extract::{Decision, Finding, Listed, PartTurn};
use crate::model::{self, Author, Quote, RecordContent};

const MAX_FINDINGS: usize = 50;
const MAX_BODY_CHARS: usize = 4_000;
const MAX_ALIASES: usize = 10;
const MAX_ALIAS_CHARS: usize = 100;
const MAX_QUOTES: usize = 10;
const MAX_QUOTE_CHARS: usize = 2_000;

#[derive(Debug)]
pub struct PartResult {
    pub summary: String,
    pub findings: Vec<Finding>,
    pub rejected: i64,
    pub invalid: i64,
}

#[derive(Deserialize)]
struct RawFinding {
    kind: String,
    title: String,
    body: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    valid_from: Option<String>,
    #[serde(default)]
    valid_until: Option<String>,
    #[serde(default)]
    links: Vec<RawLink>,
    quotes: Vec<RawQuote>,
    #[serde(default)]
    repo: Option<Value>,
}

#[derive(Deserialize)]
struct RawLink {
    #[serde(rename = "type")]
    link_type: String,
    to: usize,
}

#[derive(Deserialize)]
struct RawQuote {
    turn: i64,
    text: String,
    #[serde(default)]
    states_fact: bool,
}

#[derive(Deserialize)]
struct RawDecision {
    finding: usize,
    relation: String,
    #[serde(default)]
    record: Option<String>,
}

pub(crate) fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn json_object_of(text: &str) -> Result<serde_json::Map<String, Value>, String> {
    let trimmed = text.trim();
    let body = match trimmed.strip_prefix("```") {
        Some(rest) => {
            let after_open = rest.split_once('\n').map(|(_, rest)| rest).unwrap_or("");
            let inner = match after_open.rfind("```") {
                Some(close) => &after_open[..close],
                None => after_open,
            };

            inner.trim()
        }
        None => trimmed,
    };
    let candidate = if body.starts_with('{') {
        body
    } else {
        match (body.find('{'), body.rfind('}')) {
            (Some(start), Some(end)) if end > start => &body[start..=end],
            _ => {
                return Err(
                    "model output is not a JSON object: no JSON object in the output".to_string(),
                );
            }
        }
    };
    let value: Value = serde_json::from_str(candidate)
        .map_err(|error| format!("model output is not a JSON object: {error}"))?;
    match value {
        Value::Object(object) => Ok(object),
        _ => Err("model output is not a JSON object: the JSON value is not an object".to_string()),
    }
}

fn optional_time(text: Option<String>) -> Result<Option<jiff::Timestamp>, String> {
    text.map(|value| model::parse_time_input(&value))
        .transpose()
}

struct Built {
    finding: Finding,
    links: Vec<(String, usize)>,
}

fn build_finding(raw: RawFinding, part: &[PartTurn], scope: &str) -> Result<Option<Built>, String> {
    if raw.body.chars().count() > MAX_BODY_CHARS {
        return Err("body is longer than 4000 characters".to_string());
    }
    let aliases: Vec<String> = raw.aliases.into_iter().take(MAX_ALIASES).collect();
    if aliases
        .iter()
        .any(|alias| alias.chars().count() > MAX_ALIAS_CHARS)
    {
        return Err("alias is longer than 100 characters".to_string());
    }
    if raw.quotes.is_empty() || raw.quotes.len() > MAX_QUOTES {
        return Err("a finding needs 1 to 10 quotes".to_string());
    }
    for raw_quote in &raw.quotes {
        let collapsed = collapse_whitespace(&raw_quote.text);
        if collapsed.is_empty() || collapsed.chars().count() > MAX_QUOTE_CHARS {
            return Err("a quote must be 1 to 2000 characters".to_string());
        }
    }

    let valid_from = optional_time(raw.valid_from)?;
    let valid_until = optional_time(raw.valid_until)?;
    let content = RecordContent {
        kind: raw.kind,
        title: raw.title,
        body: raw.body,
        aliases,
        scope: scope.to_string(),
        valid_from,
        valid_until,
    }
    .normalize()?;

    let mut quotes = Vec::new();
    let mut confirmed = false;
    for raw_quote in &raw.quotes {
        let collapsed = collapse_whitespace(&raw_quote.text);
        let named = part
            .iter()
            .find(|turn| turn.turn == raw_quote.turn)
            .filter(|turn| collapse_whitespace(&turn.text).contains(&collapsed));
        let matched = named.or_else(|| {
            part.iter()
                .find(|turn| collapse_whitespace(&turn.text).contains(&collapsed))
        });
        let Some(turn) = matched else {
            return Ok(None);
        };
        if turn.author == Author::User && raw_quote.states_fact {
            confirmed = true;
        }
        quotes.push(Quote {
            author: turn.author,
            at: turn.at,
            text: raw_quote.text.trim().to_string(),
        });
    }

    let links = raw
        .links
        .into_iter()
        .filter_map(|link| {
            model::validate_link_type(&link.link_type)
                .ok()
                .map(|link_type| (link_type, link.to))
        })
        .collect();

    Ok(Some(Built {
        finding: Finding {
            content,
            links: Vec::new(),
            quotes,
            confirmed,
        },
        links,
    }))
}

/// The default scope of a finding that names no usable `repo` (R7).
pub fn default_scope(session_repo: Option<&str>, offered: &[String]) -> String {
    match session_repo {
        Some(repo) => repo.to_string(),
        None if offered.len() == 1 => offered[0].clone(),
        None => "global".to_string(),
    }
}

fn resolved_scope(raw: &RawFinding, default_scope: &str, offered: Option<&[String]>) -> String {
    let Some(offered) = offered else {
        return default_scope.to_string();
    };
    match raw.repo.as_ref().and_then(Value::as_str) {
        Some("global") => "global".to_string(),
        Some(repo) if offered.iter().any(|known| known == repo) => repo.to_string(),
        _ => default_scope.to_string(),
    }
}

pub fn parse_extract(text: &str, part: &[PartTurn], scope: &str) -> Result<PartResult, String> {
    parse_extract_inner(text, part, scope, None)
}

/// Parses an extract step's output against the exact offered list of that step.
pub fn parse_extract_offered(
    text: &str,
    part: &[PartTurn],
    default_scope: &str,
    offered: &[String],
) -> Result<PartResult, String> {
    parse_extract_inner(text, part, default_scope, Some(offered))
}

fn parse_extract_inner(
    text: &str,
    part: &[PartTurn],
    default_scope: &str,
    offered: Option<&[String]>,
) -> Result<PartResult, String> {
    let object = json_object_of(text)?;
    let summary = object
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|summary| !summary.is_empty())
        .ok_or_else(|| "model output has no summary".to_string())?;
    let summary = cut_summary(summary);
    let items = object
        .get("findings")
        .and_then(Value::as_array)
        .ok_or_else(|| "model output has no findings array".to_string())?
        .clone();

    let mut kept: Vec<(usize, Built)> = Vec::new();
    let mut rejected = 0i64;
    let mut invalid = 0i64;
    for (index, item) in items.into_iter().enumerate() {
        if index >= MAX_FINDINGS {
            invalid += 1;
            continue;
        }
        let Ok(raw) = serde_json::from_value::<RawFinding>(item) else {
            invalid += 1;
            continue;
        };
        let scope = resolved_scope(&raw, default_scope, offered);
        match build_finding(raw, part, &scope) {
            Ok(Some(built)) => kept.push((index, built)),
            Ok(None) => rejected += 1,
            Err(_) => invalid += 1,
        }
    }

    let remap: HashMap<usize, usize> = kept
        .iter()
        .enumerate()
        .map(|(new_index, (old_index, _))| (*old_index, new_index))
        .collect();
    let mut findings = Vec::new();
    for (old_index, built) in kept {
        let from = remap[&old_index];
        let mut finding = built.finding;
        for (link_type, to) in built.links {
            let Some(&target) = remap.get(&to) else {
                continue;
            };
            if target == from {
                continue;
            }
            finding.links.push((link_type, target));
        }
        findings.push(finding);
    }

    Ok(PartResult {
        summary,
        findings,
        rejected,
        invalid,
    })
}

pub fn parse_judge(text: &str, batch: &[Listed]) -> Result<Vec<(usize, Decision)>, String> {
    let object = json_object_of(text)?;
    let decisions = object
        .get("decisions")
        .ok_or_else(|| "invalid judge output: no decisions array".to_string())?;
    let decisions: Vec<RawDecision> = serde_json::from_value(decisions.clone())
        .map_err(|error| format!("invalid judge output: {error}"))?;

    let mut decided: BTreeMap<usize, Decision> = BTreeMap::new();
    for decision in decisions {
        let finding = decision.finding;
        let Some(listed) = batch
            .iter()
            .find(|listed| listed.finding == decision.finding)
        else {
            return Err(format!(
                "invalid judge output: finding {} is not listed",
                decision.finding
            ));
        };
        if decided.contains_key(&decision.finding) {
            return Err(format!(
                "invalid judge output: finding {} has more than one decision",
                decision.finding
            ));
        }

        let decision = match decision.relation.as_str() {
            "new" => {
                if decision.record.is_some() {
                    return Err(format!(
                        "invalid judge output: new takes no record for finding {}",
                        decision.finding
                    ));
                }
                Decision::New
            }
            relation @ ("same" | "changed") => {
                let Some(record) = decision.record else {
                    return Err(format!(
                        "invalid judge output: {relation} needs a record for finding {}",
                        decision.finding
                    ));
                };
                let Some((_, target)) = listed.handles.iter().find(|(handle, _)| handle == &record)
                else {
                    return Err(format!(
                        "invalid judge output: {record} is not a candidate of finding {}",
                        decision.finding
                    ));
                };
                if relation == "same" {
                    Decision::Same(target.clone())
                } else {
                    Decision::Changed(target.clone())
                }
            }
            other => {
                return Err(format!("invalid judge output: unknown relation {other:?}"));
            }
        };
        decided.insert(finding, decision);
    }

    for listed in batch {
        if !decided.contains_key(&listed.finding) {
            return Err(format!(
                "invalid judge output: no decision for finding {}",
                listed.finding
            ));
        }
    }

    Ok(decided.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use serde_json::json;

    use super::*;
    use crate::extract::{Decision, Listed, PartTurn, Target};
    use crate::model::Author;

    fn ts(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn part() -> Vec<PartTurn> {
        vec![
            PartTurn {
                turn: 0,
                author: Author::User,
                at: Some(ts("2026-12-01T10:00:01Z")),
                text: "We decided: the ck server listens on port 7878.".to_string(),
            },
            PartTurn {
                turn: 1,
                author: Author::Assistant,
                at: Some(ts("2026-12-01T10:00:02Z")),
                text: "I recommend Postgres 17 for the store.".to_string(),
            },
            PartTurn {
                turn: 2,
                author: Author::Tool,
                at: None,
                text: "error: port 7878 already in use".to_string(),
            },
        ]
    }

    fn quote(turn: i64, text: &str, states_fact: bool) -> Value {
        json!({"turn": turn, "text": text, "states_fact": states_fact})
    }

    fn finding_json(title: &str, quotes: Value) -> Value {
        json!({
            "kind": "fact",
            "title": title,
            "body": "a fact body",
            "aliases": [],
            "valid_from": null,
            "valid_until": null,
            "links": [],
            "quotes": quotes,
        })
    }

    fn doc(summary: &str, findings: Value) -> String {
        json!({"summary": summary, "findings": findings}).to_string()
    }

    fn good_finding() -> Value {
        finding_json(
            "Server port",
            json!([quote(0, "the ck server listens on port 7878", true)]),
        )
    }

    #[test]
    fn json_object_of_strips_fences_and_prose() {
        let fenced = format!("```json\n{}\n```", json!({"summary": "s", "findings": []}));
        let object = json_object_of(&fenced).unwrap();
        assert_eq!(object["summary"], json!("s"));

        let prose = json_object_of("Here it is: {\"summary\":\"s\",\"findings\":[]} done").unwrap();
        assert_eq!(prose["summary"], json!("s"));

        assert!(
            json_object_of("[1]")
                .unwrap_err()
                .contains("not a JSON object")
        );
        assert!(
            json_object_of("no json")
                .unwrap_err()
                .contains("not a JSON object")
        );
    }

    #[test]
    fn missing_summary_or_findings_is_invalid_output() {
        assert!(
            parse_extract(r#"{"findings":[]}"#, &part(), "global")
                .unwrap_err()
                .contains("no summary")
        );
        assert!(
            parse_extract(r#"{"summary":"","findings":[]}"#, &part(), "global")
                .unwrap_err()
                .contains("no summary")
        );
        assert!(
            parse_extract(r#"{"summary":"s"}"#, &part(), "global")
                .unwrap_err()
                .contains("no findings array")
        );
    }

    #[test]
    fn zero_findings_is_valid() {
        let result = parse_extract(&doc("A short summary.", json!([])), &part(), "global").unwrap();

        assert_eq!(result.summary, "A short summary.");
        assert!(result.findings.is_empty());
        assert_eq!(result.rejected, 0);
        assert_eq!(result.invalid, 0);
    }

    #[test]
    fn fabricated_quote_rejects_only_that_finding() {
        let findings = json!([
            good_finding(),
            finding_json(
                "Fabricated",
                json!([quote(0, "the server listens on port 9999", true)])
            ),
        ]);

        let result = parse_extract(&doc("s", findings), &part(), "global").unwrap();

        assert_eq!(result.rejected, 1);
        assert_eq!(result.findings.len(), 1);
        assert_eq!(result.findings[0].content.title, "Server port");
        assert_eq!(
            result.findings[0].quotes[0].text,
            "the ck server listens on port 7878"
        );
    }

    #[test]
    fn quote_matches_with_collapsed_whitespace_and_wrong_turn_number() {
        let findings = json!([finding_json(
            "Server port",
            json!([quote(1, "listens   on port\n7878", true)])
        )]);

        let result = parse_extract(&doc("s", findings), &part(), "global").unwrap();

        assert_eq!(result.findings.len(), 1);
        let quote = &result.findings[0].quotes[0];
        assert_eq!(quote.author, Author::User);
        assert_eq!(quote.at, Some(ts("2026-12-01T10:00:01Z")));
        assert!(result.findings[0].confirmed);
    }

    #[test]
    fn quote_from_another_part_is_rejected() {
        let findings = json!([finding_json(
            "Elsewhere",
            json!([quote(5, "text that is in no stored turn", false)])
        )]);

        let result = parse_extract(&doc("s", findings), &part(), "global").unwrap();

        assert_eq!(result.rejected, 1);
        assert!(result.findings.is_empty());
    }

    #[test]
    fn user_statement_is_confirmed_and_assistant_recommendation_is_not() {
        let findings = json!([
            finding_json(
                "A",
                json!([quote(0, "the ck server listens on port 7878", true)])
            ),
            finding_json(
                "B",
                json!([quote(1, "I recommend Postgres 17 for the store", true)])
            ),
            finding_json(
                "C",
                json!([quote(0, "the ck server listens on port 7878", false)])
            ),
        ]);

        let result = parse_extract(&doc("s", findings), &part(), "global").unwrap();

        assert_eq!(result.findings.len(), 3);
        assert!(result.findings[0].confirmed);
        assert!(!result.findings[1].confirmed);
        assert!(!result.findings[2].confirmed);
    }

    #[test]
    fn author_comes_from_the_turn_not_the_model() {
        let findings = json!([finding_json(
            "Postgres",
            json!([{"turn": 1, "text": "Postgres 17 for the store", "states_fact": true,
                    "author": "user"}])
        )]);

        let result = parse_extract(&doc("s", findings), &part(), "global").unwrap();

        assert_eq!(result.findings[0].quotes[0].author, Author::Assistant);
        assert!(!result.findings[0].confirmed);
    }

    #[test]
    fn scope_comes_from_the_session() {
        let mut item = good_finding();
        item["scope"] = json!("github.com/other/repo");

        let result =
            parse_extract(&doc("s", json!([item])), &part(), "github.com/acme/widgets").unwrap();

        assert_eq!(result.findings[0].content.scope, "github.com/acme/widgets");
    }

    #[test]
    fn bad_fields_drop_only_that_finding() {
        let mut long_body = good_finding();
        long_body["body"] = json!("b".repeat(4_001));

        let mut bad_window = good_finding();
        bad_window["valid_from"] = json!("next week");

        let bad_items = vec![
            finding_json(
                "",
                json!([quote(0, "the ck server listens on port 7878", true)]),
            ),
            finding_json(
                &"a".repeat(301),
                json!([quote(0, "the ck server listens on port 7878", true)]),
            ),
            long_body,
            json!({
                "kind": "fact", "title": "No quotes", "body": "body",
                "aliases": [], "valid_from": null, "valid_until": null,
                "links": [], "quotes": [],
            }),
            finding_json(
                "Too many quotes",
                json!(vec![
                    quote(0, "the ck server listens on port 7878", false);
                    11
                ]),
            ),
            finding_json("Long quote", json!([quote(0, &"a".repeat(2_001), false)])),
            bad_window,
        ];

        for bad in bad_items {
            let result =
                parse_extract(&doc("s", json!([bad, good_finding()])), &part(), "global").unwrap();

            assert_eq!(result.findings.len(), 1, "{result:?}");
            assert_eq!(result.invalid, 1, "{result:?}");
            assert_eq!(result.rejected, 0, "{result:?}");
        }

        let many: Vec<Value> = (0..51).map(|_| good_finding()).collect();
        let result = parse_extract(&doc("s", json!(many)), &part(), "global").unwrap();
        assert_eq!(result.findings.len(), 50);
        assert_eq!(result.invalid, 1);
    }

    #[test]
    fn free_text_kind_is_kept() {
        let mut item = good_finding();
        item["kind"] = json!("vendor-contract");

        let result = parse_extract(&doc("s", json!([item])), &part(), "global").unwrap();

        assert_eq!(result.findings[0].content.kind, "vendor-contract");
    }

    #[test]
    fn links_are_remapped_and_bad_links_dropped() {
        let first = good_finding();
        let rejected = finding_json(
            "Fabricated",
            json!([quote(0, "the server listens on port 9999", true)]),
        );
        let mut third = good_finding();
        third["links"] = json!([
            {"type": "depends_on", "to": 0},
            {"type": "uses", "to": 1},
            {"type": "uses", "to": 2},
            {"type": "two words", "to": 0},
            {"type": "uses", "to": 9},
        ]);

        let result = parse_extract(
            &doc("s", json!([first, rejected, third])),
            &part(),
            "global",
        )
        .unwrap();

        assert_eq!(result.findings.len(), 2);
        assert_eq!(
            result.findings[1].links,
            vec![("depends_on".to_string(), 0)]
        );
    }

    #[test]
    fn long_summary_is_cut_to_4000_chars() {
        let original: String = "\"é".repeat(2_000);

        let result = parse_extract(&doc(&original, json!([])), &part(), "global").unwrap();

        let size = serde_json::to_string(&result.summary)
            .unwrap()
            .chars()
            .count();
        assert!(size <= 4_000, "{size}");
        assert!(original.starts_with(&result.summary));
    }

    fn batch() -> Vec<Listed> {
        vec![
            Listed {
                finding: 0,
                earlier: Vec::new(),
                set: vec![("rec0000000".to_string(), 1)],
                handles: vec![
                    ("R1".to_string(), Target::Record("rec0000000".to_string())),
                    ("F3".to_string(), Target::Finding(3)),
                ],
            },
            Listed {
                finding: 1,
                earlier: Vec::new(),
                set: Vec::new(),
                handles: vec![("R2".to_string(), Target::Record("rec0000002".to_string()))],
            },
        ]
    }

    #[test]
    fn judge_output_needs_one_valid_decision_per_finding() {
        let valid = json!({"decisions": [
            {"finding": 0, "relation": "same", "record": "R1"},
            {"finding": 1, "relation": "new", "record": null},
        ]})
        .to_string();
        assert_eq!(
            parse_judge(&valid, &batch()).unwrap(),
            vec![
                (0, Decision::Same(Target::Record("rec0000000".to_string()))),
                (1, Decision::New),
            ]
        );

        let finding_handle = json!({"decisions": [
            {"finding": 0, "relation": "changed", "record": "F3"},
            {"finding": 1, "relation": "new"},
        ]})
        .to_string();
        assert_eq!(
            parse_judge(&finding_handle, &batch()).unwrap()[0],
            (0, Decision::Changed(Target::Finding(3)))
        );

        let broken = [
            json!({"decisions": [{"finding": 0, "relation": "new", "record": null}]}),
            json!({"decisions": [
                {"finding": 0, "relation": "new", "record": null},
                {"finding": 0, "relation": "new", "record": null},
            ]}),
            json!({"decisions": [
                {"finding": 0, "relation": "same", "record": "R9"},
                {"finding": 1, "relation": "new", "record": null},
            ]}),
            json!({"decisions": [
                {"finding": 0, "relation": "same", "record": null},
                {"finding": 1, "relation": "new", "record": null},
            ]}),
            json!({"decisions": [
                {"finding": 0, "relation": "new", "record": null},
                {"finding": 1, "relation": "new", "record": "R2"},
            ]}),
        ];
        for text in broken {
            let error = parse_judge(&text.to_string(), &batch()).unwrap_err();
            assert!(error.starts_with("invalid judge output"), "{error}");
        }
    }
    #[test]
    fn repo_choice_table() {
        let offered = vec![
            "github.com/acme/a".to_string(),
            "github.com/acme/b".to_string(),
        ];
        let default = default_scope(None, &offered);
        assert_eq!(default, "global");
        let mut item = good_finding();
        let cases = [
            (json!("github.com/acme/a"), "github.com/acme/a"),
            (json!("global"), "global"),
            (Value::Null, "global"),
            (json!(1), "global"),
            (json!(true), "global"),
            (json!([]), "global"),
            (json!({}), "global"),
            (json!("not a repo"), "global"),
            (json!("github.com/evil/x"), "global"),
            (json!("Global"), "global"),
        ];
        for (repo, expected) in cases {
            item["repo"] = repo;
            let result = parse_extract_offered(
                &doc("s", json!([item.clone()])),
                &part(),
                &default,
                &offered,
            )
            .unwrap();
            assert_eq!(result.findings.len(), 1);
            assert_eq!(result.findings[0].content.scope, expected);
            assert_eq!(result.invalid, 0);
        }
        item.as_object_mut().unwrap().remove("repo");
        let result =
            parse_extract_offered(&doc("s", json!([item])), &part(), &default, &offered).unwrap();
        assert_eq!(result.findings[0].content.scope, "global");
        assert_eq!(result.invalid, 0);
    }

    #[test]
    fn default_scope_rule() {
        assert_eq!(
            default_scope(Some("github.com/acme/r"), &["x".to_string()]),
            "github.com/acme/r"
        );
        assert_eq!(
            default_scope(None, &["github.com/acme/a".to_string()]),
            "github.com/acme/a"
        );
        assert_eq!(default_scope(None, &[]), "global");
        assert_eq!(
            default_scope(
                None,
                &[
                    "github.com/acme/a".to_string(),
                    "github.com/acme/b".to_string()
                ]
            ),
            "global"
        );
    }

    #[test]
    fn parse_extract_ignores_repo() {
        let mut item = good_finding();
        item["repo"] = json!("global");

        let result = parse_extract(&doc("s", json!([item])), &part(), "github.com/acme/w").unwrap();

        assert_eq!(result.findings[0].content.scope, "github.com/acme/w");
    }
}
