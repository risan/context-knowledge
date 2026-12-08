mod words;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use jiff::Timestamp;
use serde::Deserialize;

use crate::embedding::{Embedder, EngineState, Semantic};
use crate::ids;
use crate::model::{self, Action, Change, Link, RecordContent, RecordState, Source, Status};
use crate::store::portable::{ImportError, RecordHistory};
use crate::store::search::SearchParams;
use crate::store::vectors::EmbedRun;
use crate::store::{Store, StoredRecord};

const FIXTURE: &str = include_str!("../../eval/fixture.toml");
const QUESTIONS: &str = include_str!("../../eval/questions.toml");
const QUESTIONS_V2: &str = include_str!("../../eval/questions-v2.toml");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    version: i64,
    now: String,
    records: Vec<FixtureRecordFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureRecordFile {
    id: String,
    kind: String,
    title: String,
    body: String,
    #[serde(default)]
    aliases: Vec<String>,
    scope: String,
    status: String,
    valid_from: Option<String>,
    valid_until: Option<String>,
    created_at: String,
    #[serde(default)]
    links: Vec<FixtureLinkFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureLinkFile {
    #[serde(rename = "type")]
    link_type: String,
    to: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuestionFile {
    version: i64,
    questions: Vec<Question>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionType {
    ExactId,
    Alias,
    Relationship,
    Direct,
    Paraphrased,
    TimeScoped,
    Superseded,
    UnseenTopic,
}

impl QuestionType {
    pub const ALL: [QuestionType; 8] = [
        QuestionType::ExactId,
        QuestionType::Alias,
        QuestionType::Relationship,
        QuestionType::Direct,
        QuestionType::Paraphrased,
        QuestionType::TimeScoped,
        QuestionType::Superseded,
        QuestionType::UnseenTopic,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            QuestionType::ExactId => "exact_id",
            QuestionType::Alias => "alias",
            QuestionType::Relationship => "relationship",
            QuestionType::Direct => "direct",
            QuestionType::Paraphrased => "paraphrased",
            QuestionType::TimeScoped => "time_scoped",
            QuestionType::Superseded => "superseded",
            QuestionType::UnseenTopic => "unseen_topic",
        }
    }

    fn minimum(&self) -> usize {
        match self {
            QuestionType::ExactId => 10,
            QuestionType::Alias => 10,
            QuestionType::Relationship => 10,
            QuestionType::Direct => 15,
            QuestionType::Paraphrased => 30,
            QuestionType::TimeScoped => 10,
            QuestionType::Superseded => 10,
            QuestionType::UnseenTopic => 10,
        }
    }
}

/// Whether a v2 question was already used for tuning or is held back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    Tune,
    Hold,
}

/// Where a v2 question came from: reused v1 text, or newly written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    V1,
    New,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    En,
    Id,
    Es,
    De,
}

impl Lang {
    pub fn as_str(&self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Id => "id",
            Lang::Es => "es",
            Lang::De => "de",
        }
    }
}

/// Fixture v1 is frozen, so its one non-English record is a constant.
const NON_ENGLISH_RECORDS: [(&str, Lang); 1] = [("r000000020", Lang::Id)];

fn record_lang(id: &str) -> Lang {
    NON_ENGLISH_RECORDS
        .iter()
        .find(|(record, _)| *record == id)
        .map(|(_, lang)| *lang)
        .unwrap_or(Lang::En)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    #[serde(rename = "type")]
    pub kind: QuestionType,
    pub text: String,
    pub expect: String,
    pub repo: Option<String>,
    #[serde(default)]
    pub split: Option<Split>,
    #[serde(default)]
    pub origin: Option<Origin>,
    #[serde(default)]
    pub lang: Option<Lang>,
}

#[derive(Clone, Debug)]
pub struct QuestionSet {
    pub version: i64,
    pub questions: Vec<Question>,
}

#[derive(Clone, Debug)]
pub struct FixtureRecord {
    pub scope: String,
    pub status: Status,
    pub valid_until: Option<Timestamp>,
}

pub struct Fixture {
    pub version: i64,
    pub now: Timestamp,
    pub records: BTreeMap<String, FixtureRecord>,
}

pub fn load_fixture(store: &mut Store) -> Result<Fixture, String> {
    let (fixture, histories) = fixture_histories()?;
    store
        .import_histories(histories.into_iter().map(Ok), false)
        .map_err(|error| match error {
            ImportError::Store(store_error) => store_error.to_string(),
            other => other.to_string(),
        })?;

    Ok(fixture)
}

pub fn fixture_histories() -> Result<(Fixture, Vec<RecordHistory>), String> {
    let file: FixtureFile =
        toml::from_str(FIXTURE).map_err(|error| format!("invalid fixture.toml: {error}"))?;
    let now = parse_time(&file.now, "fixture now")?;
    let mut histories = Vec::with_capacity(file.records.len());
    let mut fixture = Fixture {
        version: file.version,
        now,
        records: BTreeMap::new(),
    };
    for record in file.records {
        let status = Status::parse(&record.status).ok_or_else(|| {
            format!(
                "fixture record {} has status {:?}",
                record.id, record.status
            )
        })?;
        if !ids::is_valid_id(&record.id) {
            return Err(format!("fixture record {} is not a valid ID", record.id));
        }
        let content = RecordContent {
            kind: record.kind,
            title: record.title,
            body: record.body,
            aliases: record.aliases,
            scope: record.scope.clone(),
            valid_from: parse_optional(&record.valid_from, "valid_from")?,
            valid_until: parse_optional(&record.valid_until, "valid_until")?,
        }
        .normalize()
        .map_err(|error| format!("fixture record {}: {error}", record.id))?;
        let created_at = parse_time(&record.created_at, "created_at")?;
        let links = record
            .links
            .into_iter()
            .map(|link| Link {
                link_type: link.link_type,
                target: link.to,
            })
            .collect();
        let state = RecordState {
            content,
            status,
            sources: vec![Source::Owner {
                note: Some("ck eval fixture".to_string()),
                added_at: created_at,
            }],
            links,
        };
        if fixture
            .records
            .insert(
                record.id.clone(),
                FixtureRecord {
                    scope: record.scope,
                    status,
                    valid_until: state.content.valid_until,
                },
            )
            .is_some()
        {
            return Err(format!("fixture record {} is not unique", record.id));
        }
        histories.push(RecordHistory {
            id: record.id.clone(),
            created_at,
            versions: vec![StoredRecord {
                id: record.id,
                version: 1,
                current_version: 1,
                state,
                created_at,
                updated_at: created_at,
                change: Change {
                    action: Action::Add,
                    device: None,
                    restored_from: None,
                },
            }],
        });
    }
    Ok((fixture, histories))
}

pub fn questions() -> Result<QuestionSet, String> {
    let file: QuestionFile =
        toml::from_str(QUESTIONS).map_err(|error| format!("invalid questions.toml: {error}"))?;

    Ok(QuestionSet {
        version: file.version,
        questions: file.questions,
    })
}

pub fn questions_v2() -> Result<QuestionSet, String> {
    let file: QuestionFile = toml::from_str(QUESTIONS_V2)
        .map_err(|error| format!("invalid questions-v2.toml: {error}"))?;

    Ok(QuestionSet {
        version: file.version,
        questions: file.questions,
    })
}

fn parse_time(text: &str, field: &str) -> Result<Timestamp, String> {
    text.parse::<Timestamp>()
        .map_err(|error| format!("invalid {field} {text:?}: {error}"))
}

fn parse_optional(text: &Option<String>, field: &str) -> Result<Option<Timestamp>, String> {
    match text {
        Some(text) => Ok(Some(
            model::parse_time_input(text).map_err(|error| format!("invalid {field}: {error}"))?,
        )),
        None => Ok(None),
    }
}

fn is_current(record: &FixtureRecord, now: Timestamp) -> bool {
    matches!(
        record.status,
        Status::Unverified | Status::Confirmed | Status::Conflict
    ) && record.valid_until.is_none_or(|until| until >= now)
}

fn in_scope(record: &FixtureRecord, repo: Option<&str>) -> bool {
    record.scope == "global" || Some(record.scope.as_str()) == repo
}

fn is_bad(record: &FixtureRecord, now: Timestamp, repo: Option<&str>) -> bool {
    !is_current(record, now) || !in_scope(record, repo)
}

pub fn validate(fixture: &Fixture, questions: &QuestionSet) -> Result<(), String> {
    let mut seen_ids = BTreeSet::new();
    for id in fixture.records.keys() {
        if !seen_ids.insert(id.clone()) {
            return Err(format!("fixture record {id} is not unique"));
        }
    }
    let file: FixtureFile =
        toml::from_str(FIXTURE).map_err(|error| format!("invalid fixture.toml: {error}"))?;
    for record in &file.records {
        for link in &record.links {
            if !fixture.records.contains_key(&link.to) {
                return Err(format!(
                    "fixture record {} links to missing record {}",
                    record.id, link.to
                ));
            }
        }
    }
    if questions.version >= 2 {
        v2_question_rules(&file, &crate::eval::questions()?, questions)?;
        v2_counts(questions)?;
    }

    let mut counts = BTreeMap::new();
    for question in &questions.questions {
        *counts.entry(question.kind).or_insert(0_usize) += 1;
        let record = fixture.records.get(&question.expect).ok_or_else(|| {
            format!(
                "question {:?} expects missing {}",
                question.text, question.expect
            )
        })?;
        if !is_current(record, fixture.now) {
            return Err(format!(
                "question {:?} expects {} which is not current at now",
                question.text, question.expect
            ));
        }
        if !in_scope(record, question.repo.as_deref()) {
            return Err(format!(
                "question {:?} expects {} outside its scope",
                question.text, question.expect
            ));
        }
        match question.kind {
            QuestionType::ExactId => {
                if question.text.to_lowercase() != question.expect {
                    return Err(format!(
                        "exact_id question {:?} does not state its ID",
                        question.text
                    ));
                }
            }
            QuestionType::Alias => {
                let expected = file
                    .records
                    .iter()
                    .find(|record| record.id == question.expect)
                    .expect("the expected record exists");
                let text = model::normalize_key(&question.text);
                let matches = expected
                    .aliases
                    .iter()
                    .any(|alias| model::normalize_key(alias) == text);
                if !matches {
                    return Err(format!(
                        "alias question {:?} is not an alias of {}",
                        question.text, question.expect
                    ));
                }
                for (id, record) in &fixture.records {
                    if id == &question.expect || !in_scope(record, question.repo.as_deref()) {
                        continue;
                    }
                    let other = file.records.iter().find(|record| &record.id == id).unwrap();
                    if model::normalize_key(&other.title) == text
                        || other
                            .aliases
                            .iter()
                            .any(|alias| model::normalize_key(alias) == text)
                    {
                        return Err(format!(
                            "alias question {:?} is shared by {}",
                            question.text, id
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    for kind in QuestionType::ALL {
        let count = counts.get(&kind).copied().unwrap_or(0);
        if count < kind.minimum() {
            return Err(format!(
                "only {count} {} questions; the fixture needs {}",
                kind.as_str(),
                kind.minimum()
            ));
        }
    }

    Ok(())
}

fn same_question(left: &Question, right: &Question) -> bool {
    left.kind == right.kind
        && left.text == right.text
        && left.expect == right.expect
        && left.repo == right.repo
}

/// The v2-only rules: every question is marked TUNE or HOLD and records its
/// origin; a reused v1 question is TUNE and really is in v1; a paraphrase names
/// its language and reuses no title or alias word of its record. All word
/// offenders are reported together.
fn v2_question_rules(
    file: &FixtureFile,
    v1: &QuestionSet,
    questions: &QuestionSet,
) -> Result<(), String> {
    let mut offenders = Vec::new();
    for question in &questions.questions {
        let Some(split) = question.split else {
            return Err(format!("question {:?} has no split", question.text));
        };
        let Some(origin) = question.origin else {
            return Err(format!("question {:?} has no origin", question.text));
        };
        match origin {
            Origin::V1 => {
                if split != Split::Tune {
                    return Err(format!("question {:?} must be tune", question.text));
                }
                if !v1.questions.iter().any(|old| same_question(old, question)) {
                    return Err(format!(
                        "question {:?} is not in questions v1",
                        question.text
                    ));
                }
            }
            Origin::New => {
                if v1.questions.iter().any(|old| same_question(old, question)) {
                    return Err(format!("question {:?} is in questions v1", question.text));
                }
            }
        }
        if question.kind == QuestionType::Paraphrased {
            let Some(lang) = question.lang else {
                return Err(format!("question {:?} has no lang", question.text));
            };
            let Some(expected) = file
                .records
                .iter()
                .find(|record| record.id == question.expect)
            else {
                // The per-question loop reports a missing expected record.
                continue;
            };
            let reused =
                words::reused_words(&question.text, lang, &expected.title, &expected.aliases);
            if !reused.is_empty() {
                offenders.push(format!(
                    "question {:?} reuses {reused:?} of {:?}",
                    question.text, question.expect
                ));
            }
        } else if question.lang.is_some() {
            return Err(format!(
                "question {:?} has a lang; only paraphrased questions carry one",
                question.text
            ));
        }
    }
    if !offenders.is_empty() {
        return Err(offenders.join("; "));
    }

    Ok(())
}

/// A v2 set has at least 12 cross-language paraphrased questions covering
/// Indonesian, Spanish and German, and at least 15 HOLD paraphrases.
fn v2_counts(questions: &QuestionSet) -> Result<(), String> {
    let paraphrased: Vec<&Question> = questions
        .questions
        .iter()
        .filter(|question| question.kind == QuestionType::Paraphrased)
        .collect();
    let cross_language: Vec<&&Question> = paraphrased
        .iter()
        .filter(|question| {
            question.lang.is_some_and(|lang| {
                matches!(lang, Lang::Id | Lang::Es | Lang::De)
                    && lang != record_lang(&question.expect)
            })
        })
        .collect();
    if cross_language.len() < 12 {
        return Err(format!(
            "only {} cross-language paraphrased questions; the set needs 12",
            cross_language.len()
        ));
    }
    for (lang, name) in [
        (Lang::Id, "Indonesian"),
        (Lang::Es, "Spanish"),
        (Lang::De, "German"),
    ] {
        if !cross_language
            .iter()
            .any(|question| question.lang == Some(lang))
        {
            return Err(format!(
                "no paraphrased question in {name}; the set needs Indonesian, Spanish and German"
            ));
        }
    }
    let hold = paraphrased
        .iter()
        .filter(|question| question.split == Some(Split::Hold))
        .count();
    if hold < 15 {
        return Err(format!(
            "only {hold} hold paraphrased questions; the set needs 15"
        ));
    }

    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct TypeScore {
    pub questions: usize,
    pub keyword_at1: usize,
    pub keyword_at5: usize,
    pub hybrid_at1: usize,
    pub hybrid_at5: usize,
}

impl TypeScore {
    fn add(&mut self, keyword_at1: bool, keyword_at5: bool, hybrid_at1: bool, hybrid_at5: bool) {
        self.questions += 1;
        self.keyword_at1 += usize::from(keyword_at1);
        self.keyword_at5 += usize::from(keyword_at5);
        self.hybrid_at1 += usize::from(hybrid_at1);
        self.hybrid_at5 += usize::from(hybrid_at5);
    }
}

#[derive(Clone, Debug)]
pub struct Miss {
    pub kind: QuestionType,
    pub question: String,
    pub expect: String,
    pub got: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct EvalReport {
    pub fixture_version: i64,
    pub questions_version: i64,
    pub records: usize,
    pub questions: QuestionSet,
    pub model: String,
    pub per_type: BTreeMap<QuestionType, TypeScore>,
    pub all: TypeScore,
    pub subsets: Vec<(&'static str, TypeScore)>,
    pub exact_alias_pass: bool,
    pub overall_pass: bool,
    pub paraphrased_pass: bool,
    pub no_worse_pass: bool,
    pub misses: Vec<Miss>,
}

impl EvalReport {
    pub fn passed(&self) -> bool {
        self.exact_alias_pass && self.overall_pass && self.paraphrased_pass && self.no_worse_pass
    }
}

/// A hit at `k` needs the expected record in the first `k` ranks and no bad
/// record above it.
pub fn hit_at(ranked: &[String], expect: &str, bad: &dyn Fn(&str) -> bool, k: usize) -> bool {
    for (rank, id) in ranked.iter().enumerate() {
        if rank >= k {
            return false;
        }
        if id == expect {
            return true;
        }
        if bad(id) {
            return false;
        }
    }

    false
}

fn rate(hits: usize, questions: usize) -> f64 {
    if questions == 0 {
        0.0
    } else {
        hits as f64 / questions as f64
    }
}

fn gate_met(hits: usize, questions: usize) -> bool {
    questions > 0 && hits * 100 >= 85 * questions
}

pub fn run(embedder: Arc<dyn Embedder>, questions: QuestionSet) -> Result<EvalReport, String> {
    let model = embedder.model_id().to_string();
    let mut store = Store::open_in_memory().map_err(|error| error.to_string())?;
    let fixture = load_fixture(&mut store)?;
    validate(&fixture, &questions)?;
    store.set_semantic(Semantic::with_embedder(embedder));
    let semantic = store
        .semantic()
        .cloned()
        .ok_or_else(|| "the eval store has no embedding engine".to_string())?;
    loop {
        match store
            .embed_pending(&semantic, 256)
            .map_err(|error| error.to_string())?
        {
            EmbedRun::Applied { read: 0, .. } => break,
            EmbedRun::Applied { .. } => continue,
            EmbedRun::NoEmbedder => return Err("the eval store has no embedder".to_string()),
            EmbedRun::Panicked(error) => return Err(format!("embedding failed: {error}")),
        }
    }
    check_ready(&semantic)?;

    let mut per_type: BTreeMap<QuestionType, TypeScore> = BTreeMap::new();
    for kind in QuestionType::ALL {
        per_type.insert(kind, TypeScore::default());
    }
    let mut all = TypeScore::default();
    let with_subsets = questions
        .questions
        .iter()
        .any(|question| question.split.is_some());
    let mut subsets: Vec<(&'static str, TypeScore)> = if with_subsets {
        vec![
            ("paraphrased tune", TypeScore::default()),
            ("paraphrased hold", TypeScore::default()),
            ("cross-language", TypeScore::default()),
        ]
    } else {
        Vec::new()
    };
    let mut misses = Vec::new();
    let now = fixture.now;

    for question in &questions.questions {
        let params = SearchParams {
            query: question.text.clone(),
            repo: question.repo.clone(),
            all_repos: false,
            history: false,
            limit: 5,
        };
        let keyword: Vec<String> = store
            .search(&params)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|hit| hit.id)
            .collect();
        let hybrid = store
            .search_hybrid(&params, now)
            .map_err(|error| error.to_string())?;
        check_ready(&semantic)?;
        let hybrid_ids: Vec<String> = hybrid.hits.into_iter().map(|hit| hit.id).collect();
        let repo = question.repo.as_deref();
        let bad_for_question = |id: &str| {
            fixture
                .records
                .get(id)
                .is_some_and(|record| is_bad(record, now, repo))
        };
        let keyword_at1 = hit_at(&keyword, &question.expect, &bad_for_question, 1);
        let keyword_at5 = hit_at(&keyword, &question.expect, &bad_for_question, 5);
        let hybrid_at1 = hit_at(&hybrid_ids, &question.expect, &bad_for_question, 1);
        let hybrid_at5 = hit_at(&hybrid_ids, &question.expect, &bad_for_question, 5);

        {
            let score = per_type
                .get_mut(&question.kind)
                .expect("every type is scored");
            score.add(keyword_at1, keyword_at5, hybrid_at1, hybrid_at5);
        }
        all.add(keyword_at1, keyword_at5, hybrid_at1, hybrid_at5);
        if with_subsets && question.kind == QuestionType::Paraphrased {
            if question.split == Some(Split::Tune) {
                subsets[0]
                    .1
                    .add(keyword_at1, keyword_at5, hybrid_at1, hybrid_at5);
            }
            if question.split == Some(Split::Hold) {
                subsets[1]
                    .1
                    .add(keyword_at1, keyword_at5, hybrid_at1, hybrid_at5);
            }
            if question
                .lang
                .is_some_and(|lang| lang != record_lang(&question.expect))
            {
                subsets[2]
                    .1
                    .add(keyword_at1, keyword_at5, hybrid_at1, hybrid_at5);
            }
        }
        if !hybrid_at5 {
            misses.push(Miss {
                kind: question.kind,
                question: question.text.clone(),
                expect: question.expect.clone(),
                got: hybrid_ids,
            });
        }
    }

    let (exact_alias_pass, overall_pass, paraphrased_pass, no_worse_pass) =
        gate_results(&per_type, &all);

    Ok(EvalReport {
        fixture_version: fixture.version,
        questions_version: questions.version,
        records: fixture.records.len(),
        questions,
        model,
        per_type,
        all,
        subsets,
        exact_alias_pass,
        overall_pass,
        paraphrased_pass,
        no_worse_pass,
        misses,
    })
}

/// G1 to G4 from the scores: exact IDs and aliases at rank 1 in both modes,
/// hybrid hit@5 overall and on paraphrased questions, and hybrid no worse than
/// keyword-only at hit@5 on every type.
fn gate_results(
    per_type: &BTreeMap<QuestionType, TypeScore>,
    all: &TypeScore,
) -> (bool, bool, bool, bool) {
    let exact_alias_pass = [QuestionType::ExactId, QuestionType::Alias]
        .iter()
        .all(|kind| {
            let score = &per_type[kind];
            score.keyword_at1 == score.questions && score.hybrid_at1 == score.questions
        });
    let overall_pass = gate_met(all.hybrid_at5, all.questions);
    let paraphrased = &per_type[&QuestionType::Paraphrased];
    let paraphrased_pass = gate_met(paraphrased.hybrid_at5, paraphrased.questions);
    let no_worse_pass = per_type
        .values()
        .all(|score| score.hybrid_at5 >= score.keyword_at5);

    (
        exact_alias_pass,
        overall_pass,
        paraphrased_pass,
        no_worse_pass,
    )
}

fn check_ready(semantic: &Semantic) -> Result<(), String> {
    if semantic.state() != EngineState::Ready {
        return Err(format!(
            "the embedding engine is not ready during eval: {}",
            semantic.reason()
        ));
    }

    Ok(())
}

fn percent(hits: usize, questions: usize) -> String {
    format!("{:.2}", rate(hits, questions))
}

pub fn render(report: &EvalReport) -> String {
    let mut text = format!(
        "ck eval: fixture v{} ({} records), questions v{} ({}), model {}\n",
        report.fixture_version,
        report.records,
        report.questions_version,
        report.questions.questions.len(),
        report.model
    );
    text.push_str("type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5\n");
    for kind in QuestionType::ALL {
        let score = &report.per_type[&kind];
        text.push_str(&format!(
            "{:<16} {:>6} {:>10} {:>10} {:>9} {:>9}\n",
            kind.as_str(),
            score.questions,
            percent(score.keyword_at1, score.questions),
            percent(score.keyword_at5, score.questions),
            percent(score.hybrid_at1, score.questions),
            percent(score.hybrid_at5, score.questions)
        ));
    }
    let all = &report.all;
    text.push_str(&format!(
        "{:<16} {:>6} {:>10} {:>10} {:>9} {:>9}\n",
        "all",
        all.questions,
        percent(all.keyword_at1, all.questions),
        percent(all.keyword_at5, all.questions),
        percent(all.hybrid_at1, all.questions),
        percent(all.hybrid_at5, all.questions)
    ));
    for (label, score) in &report.subsets {
        text.push_str(&format!(
            "{:<16} {:>6} {:>10} {:>10} {:>9} {:>9}\n",
            label,
            score.questions,
            percent(score.keyword_at1, score.questions),
            percent(score.keyword_at5, score.questions),
            percent(score.hybrid_at1, score.questions),
            percent(score.hybrid_at5, score.questions)
        ));
    }
    let pass = |ok: bool| if ok { "pass" } else { "fail" };
    text.push_str(&format!(
        "gate: exact IDs and aliases at rank 1 in both modes: {}\n",
        pass(report.exact_alias_pass)
    ));
    text.push_str(&format!(
        "gate: hybrid hit@5 overall {} >= 0.85: {}\n",
        percent(all.hybrid_at5, all.questions),
        pass(report.overall_pass)
    ));
    let paraphrased = &report.per_type[&QuestionType::Paraphrased];
    text.push_str(&format!(
        "gate: hybrid hit@5 paraphrased {} >= 0.85: {}\n",
        percent(paraphrased.hybrid_at5, paraphrased.questions),
        pass(report.paraphrased_pass)
    ));
    text.push_str(&format!(
        "gate: hybrid no worse than keyword-only at hit@5 on every type: {}\n",
        pass(report.no_worse_pass)
    ));
    if report.misses.is_empty() {
        text.push_str("hybrid misses: none\n");
    } else {
        text.push_str("hybrid misses:\n");
        for miss in &report.misses {
            text.push_str(&format!(
                "  {} {:?} expected {}, got {}\n",
                miss.kind.as_str(),
                miss.question,
                miss.expect,
                if miss.got.is_empty() {
                    "nothing".to_string()
                } else {
                    miss.got.join(" ")
                }
            ));
        }
    }
    text.push_str(&format!("result: {}\n", pass(report.passed())));

    text
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::embedding::test_hash::TestHash;

    use super::*;

    fn fixture_store() -> (Store, Fixture, QuestionSet) {
        let mut store = Store::open_in_memory().unwrap();
        let fixture = load_fixture(&mut store).unwrap();
        let questions = questions().unwrap();

        (store, fixture, questions)
    }

    #[test]
    fn eval_files_are_valid() {
        let (store, fixture, questions) = fixture_store();
        validate(&fixture, &questions).unwrap();
        assert!(store.counts().unwrap().total >= 100);

        let archived = fixture
            .records
            .values()
            .filter(|record| record.status == Status::Archived)
            .count();
        assert!(archived >= 5, "{archived} archived decoys");
        let scopes: BTreeSet<&str> = fixture
            .records
            .values()
            .map(|record| record.scope.as_str())
            .collect();
        assert!(scopes.contains("github.com/acme/widgets"));
        assert!(scopes.contains("github.com/acme/billing"));
        assert!(
            questions
                .questions
                .iter()
                .filter(|question| question.repo.is_some())
                .count()
                >= 8
        );

        let file: FixtureFile = toml::from_str(FIXTURE).unwrap();
        let by_id: BTreeMap<&str, &FixtureRecordFile> = file
            .records
            .iter()
            .map(|record| (record.id.as_str(), record))
            .collect();
        let now = fixture.now;
        for question in questions
            .questions
            .iter()
            .filter(|question| question.kind == QuestionType::Superseded)
        {
            let expected = by_id[question.expect.as_str()];
            let superseded = expected.links.iter().any(|link| {
                link.link_type == "supersedes"
                    && fixture.records.get(&link.to).is_some_and(|record| {
                        record.status == Status::Outdated && record.valid_until.is_some()
                    })
            });
            assert!(
                superseded,
                "superseded question {:?} has no outdated link",
                question.text
            );
        }
        let expired = fixture.records.values().any(|record| {
            record.valid_until.is_some_and(|until| until < now) && !is_current(record, now)
        });
        assert!(expired, "the fixture has no expired record");
        for question in questions
            .questions
            .iter()
            .filter(|question| question.kind == QuestionType::TimeScoped)
        {
            let expected = &fixture.records[&question.expect];
            let window_started = expected.valid_until.is_none_or(|until| until >= now);
            assert!(window_started, "{:?}", question.text);
        }
        let _ = by_id;
    }

    #[test]
    fn fixture_loads_with_fixed_ids() {
        let (store, fixture, _questions) = fixture_store();

        assert_eq!(
            store.counts().unwrap().total as usize,
            fixture.records.len()
        );
        let record = store.get_record("r000000000").unwrap().unwrap();
        assert_eq!(record.state.content.title, "Widgets deploys run on Mondays");
        assert_eq!(record.state.content.aliases, vec!["deploy day"]);
        assert_eq!(record.state.status, Status::Confirmed);
        assert_eq!(record.state.content.scope, "global");
        assert!(
            record
                .state
                .links
                .iter()
                .any(|link| link.link_type == "supersedes")
        );
        let freeze = store.get_record("r000000005").unwrap().unwrap();
        assert_eq!(
            freeze.state.content.valid_from.map(|at| at.to_string()),
            Some("2026-12-20T00:00:00Z".to_string())
        );
        let scoped = store.get_record("r000000040").unwrap().unwrap();
        assert_eq!(scoped.state.content.scope, "github.com/acme/widgets");
    }

    #[test]
    fn hits_count_stale_or_wrong_scope_above_as_misses() {
        let good = "good".to_string();
        let stale = "stale".to_string();
        let wrong = "wrong".to_string();
        let bad = |id: &str| id == "stale" || id == "wrong";

        assert!(hit_at(std::slice::from_ref(&good), "good", &bad, 1));
        assert!(!hit_at(
            &[stale.clone(), "x".to_string(), good.clone()],
            "good",
            &bad,
            5
        ));
        assert!(!hit_at(&[wrong.clone(), good.clone()], "good", &bad, 5));
        assert!(hit_at(&[good.clone(), stale.clone()], "good", &bad, 5));
        assert!(!hit_at(&["other".to_string()], "good", &bad, 5));
        assert!(!hit_at(std::slice::from_ref(&good), "good", &bad, 0));
    }

    #[test]
    fn gate_rules() {
        assert!(gate_met(85, 100));
        assert!(!gate_met(84, 100));
        assert!(gate_met(17, 20));

        let mut report = sample_report();
        assert!(report.passed());
        report.exact_alias_pass = false;
        assert!(!report.passed());
        let mut report = sample_report();
        report.overall_pass = false;
        assert!(!report.passed());
        let mut report = sample_report();
        report.paraphrased_pass = false;
        assert!(!report.passed());
        let mut report = sample_report();
        report.no_worse_pass = false;
        assert!(!report.passed());
    }

    #[test]
    fn unknown_question_keys_are_errors() {
        let text = "version = 1\n[[questions]]\ntype = \"direct\"\ntext = \"x\"\nexpect = \"y\"\nanswer = \"z\"\n";
        let Err(error) = toml::from_str::<QuestionFile>(text) else {
            panic!("an unknown key inside [[questions]] must be an error");
        };

        assert!(error.to_string().contains("answer"), "{error}");
    }

    #[test]
    fn gates_are_computed_from_the_scores() {
        let passing = |questions: usize| TypeScore {
            questions,
            keyword_at1: questions,
            keyword_at5: questions,
            hybrid_at1: questions,
            hybrid_at5: questions,
        };
        let base: BTreeMap<QuestionType, TypeScore> = QuestionType::ALL
            .iter()
            .map(|kind| (*kind, passing(10)))
            .collect();
        let all = passing(80);
        assert_eq!(gate_results(&base, &all), (true, true, true, true));

        let mut per_type = base.clone();
        per_type.get_mut(&QuestionType::ExactId).unwrap().hybrid_at1 = 9;
        assert_eq!(gate_results(&per_type, &all), (false, true, true, true));

        let mut per_type = base.clone();
        per_type.get_mut(&QuestionType::Alias).unwrap().keyword_at1 = 9;
        assert_eq!(gate_results(&per_type, &all), (false, true, true, true));

        let mut low = passing(100);
        low.hybrid_at5 = 84;
        assert_eq!(gate_results(&base, &low), (true, false, true, true));
        low.hybrid_at5 = 85;
        assert_eq!(gate_results(&base, &low), (true, true, true, true));

        let mut per_type = base.clone();
        let paraphrased = per_type.get_mut(&QuestionType::Paraphrased).unwrap();
        paraphrased.keyword_at5 = 5;
        paraphrased.hybrid_at5 = 8;
        assert_eq!(gate_results(&per_type, &all), (true, true, false, true));

        let mut per_type = base.clone();
        per_type.get_mut(&QuestionType::Direct).unwrap().hybrid_at5 = 9;
        assert_eq!(gate_results(&per_type, &all), (true, true, true, false));
    }

    fn sample_report() -> EvalReport {
        let mut per_type = BTreeMap::new();
        for kind in QuestionType::ALL {
            per_type.insert(
                kind,
                TypeScore {
                    questions: 10,
                    keyword_at1: 5,
                    keyword_at5: 9,
                    hybrid_at1: 5,
                    hybrid_at5: 9,
                },
            );
        }

        EvalReport {
            fixture_version: 1,
            questions_version: 1,
            records: 10,
            questions: QuestionSet {
                version: 1,
                questions: Vec::new(),
            },
            model: "test".to_string(),
            per_type,
            all: TypeScore {
                questions: 10,
                keyword_at1: 5,
                keyword_at5: 9,
                hybrid_at1: 5,
                hybrid_at5: 9,
            },
            subsets: Vec::new(),
            exact_alias_pass: true,
            overall_pass: true,
            paraphrased_pass: true,
            no_worse_pass: true,
            misses: Vec::new(),
        }
    }

    #[test]
    fn render_shows_both_modes_per_type() {
        let report = run(Arc::new(TestHash::new(&[])), questions().unwrap()).unwrap();
        let text = render(&report);

        assert!(text.starts_with("ck eval: fixture v1"), "{text}");
        for kind in QuestionType::ALL {
            assert!(text.contains(kind.as_str()), "{text}");
        }
        assert!(text.contains("all"), "{text}");
        assert_eq!(text.matches("gate: ").count(), 4, "{text}");
        assert!(text.contains("hybrid@1"), "{text}");
        assert!(text.contains("keyword@5"), "{text}");
        assert!(text.contains("result: "), "{text}");
        assert!(!text.contains("paraphrased tune"), "{text}");
        assert!(!text.contains("paraphrased hold"), "{text}");
        assert!(!text.contains("cross-language"), "{text}");
    }

    #[test]
    fn v2_report_names_its_version_and_adds_split_rows() {
        let report = run(Arc::new(TestHash::new(&[])), questions_v2().unwrap()).unwrap();
        let text = render(&report);

        assert!(
            text.starts_with("ck eval: fixture v1 (146 records), questions v2 ("),
            "{text}"
        );
        assert_eq!(text.matches("gate: ").count(), 4, "{text}");
        for label in ["paraphrased tune", "paraphrased hold", "cross-language"] {
            assert!(text.contains(label), "{text}");
        }
        let hold_paraphrased = questions_v2()
            .unwrap()
            .questions
            .iter()
            .filter(|question| {
                question.kind == QuestionType::Paraphrased && question.split == Some(Split::Hold)
            })
            .count();
        let row = text
            .lines()
            .find(|line| line.starts_with("paraphrased hold"))
            .expect("the hold row is printed");
        let printed: usize = row
            .strip_prefix("paraphrased hold")
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(printed, hold_paraphrased);
    }

    #[test]
    fn bench_questions_stay_v1() {
        let questions = questions().unwrap();

        assert_eq!(questions.version, 1);
        assert_eq!(questions.questions.len(), 105);
    }

    #[test]
    fn keyword_mode_passes_exact_ids_and_aliases() {
        let (store, fixture, questions) = fixture_store();
        for question in questions
            .questions
            .iter()
            .filter(|question| matches!(question.kind, QuestionType::ExactId | QuestionType::Alias))
        {
            let params = SearchParams {
                query: question.text.clone(),
                repo: question.repo.clone(),
                all_repos: false,
                history: false,
                limit: 5,
            };
            let hits = store.search(&params).unwrap();

            assert_eq!(hits[0].id, question.expect, "{:?}", question.text);
            assert!(
                matches!(
                    hits[0].match_kind,
                    crate::api::MatchKind::Id | crate::api::MatchKind::Alias
                ),
                "{:?}",
                question.text
            );
        }
        assert_eq!(fixture.now, "2026-12-08T00:00:00Z".parse().unwrap());
    }

    struct FailingEmbedder {
        inner: TestHash,
        fail_on: String,
    }

    impl Embedder for FailingEmbedder {
        fn model_id(&self) -> &str {
            self.inner.model_id()
        }

        fn dims(&self) -> usize {
            self.inner.dims()
        }

        fn embed(&self, text: &str) -> Option<crate::embedding::Embedding> {
            if text == self.fail_on {
                panic!("query exploded");
            }

            self.inner.embed(text)
        }
    }

    #[test]
    fn engine_failure_during_eval_is_an_error() {
        let fail_on = questions().unwrap().questions[0].text.clone();
        let embedder = FailingEmbedder {
            inner: TestHash::new(&[]),
            fail_on,
        };

        let error = run(Arc::new(embedder), questions().unwrap()).unwrap_err();

        assert!(error.contains("not ready during eval"), "{error}");
        assert!(!error.is_empty());
    }

    #[test]
    fn v2_file_is_valid() {
        let mut store = Store::open_in_memory().unwrap();
        let fixture = load_fixture(&mut store).unwrap();
        let v1 = questions().unwrap();
        let v2 = questions_v2().unwrap();
        assert_eq!(v2.version, 2);
        validate(&fixture, &v2).unwrap();

        let paraphrased: Vec<&Question> = v2
            .questions
            .iter()
            .filter(|question| question.kind == QuestionType::Paraphrased)
            .collect();
        assert!(paraphrased.len() >= 30, "{}", paraphrased.len());
        let cross_language: Vec<&&Question> = paraphrased
            .iter()
            .filter(|question| {
                question.lang.is_some_and(|lang| {
                    matches!(lang, Lang::Id | Lang::Es | Lang::De)
                        && lang != record_lang(&question.expect)
                })
            })
            .collect();
        assert!(cross_language.len() >= 12, "{}", cross_language.len());
        for lang in [Lang::Id, Lang::Es, Lang::De] {
            assert!(
                cross_language
                    .iter()
                    .any(|question| question.lang == Some(lang)),
                "the set has no cross-language question in {}",
                lang.as_str()
            );
        }
        let hold: Vec<&&Question> = paraphrased
            .iter()
            .filter(|question| question.split == Some(Split::Hold))
            .collect();
        assert!(hold.len() >= 15, "{}", hold.len());
        assert!(
            hold.iter()
                .all(|question| question.origin == Some(Origin::New)),
            "a HOLD question was reused from v1"
        );
        for question in &v2.questions {
            assert!(question.split.is_some(), "{:?}", question.text);
            assert!(question.origin.is_some(), "{:?}", question.text);
        }
        for old in v1
            .questions
            .iter()
            .filter(|question| question.kind != QuestionType::Paraphrased)
        {
            assert!(
                v2.questions.iter().any(|question| {
                    same_question(question, old)
                        && question.split == Some(Split::Tune)
                        && question.origin == Some(Origin::V1)
                }),
                "the v1 question {:?} is missing from v2",
                old.text
            );
        }
    }

    fn synthetic(kind: QuestionType, text: &str, expect: &str) -> Question {
        Question {
            kind,
            text: text.to_string(),
            expect: expect.to_string(),
            repo: None,
            split: None,
            origin: None,
            lang: None,
        }
    }

    fn fixture_file() -> FixtureFile {
        toml::from_str(FIXTURE).unwrap()
    }

    fn v2_set(questions: Vec<Question>) -> QuestionSet {
        QuestionSet {
            version: 2,
            questions,
        }
    }

    #[test]
    fn the_fixture_has_one_indonesian_record() {
        let file = fixture_file();
        let record = file
            .records
            .iter()
            .find(|record| record.id == "r000000020")
            .unwrap();

        assert_eq!(record.title, "Server staging dimatikan setiap akhir pekan");
        assert_eq!(record_lang("r000000020"), Lang::Id);
        assert_eq!(record_lang("r000000000"), Lang::En);
    }

    #[test]
    fn v2_rules_need_split_and_origin() {
        let file = fixture_file();
        let v1 = questions().unwrap();
        let mut question = synthetic(QuestionType::Direct, "when is the deploy", "r000000000");
        question.origin = Some(Origin::New);
        let error = v2_question_rules(&file, &v1, &v2_set(vec![question])).unwrap_err();
        assert!(error.contains("has no split"), "{error}");

        let mut question = synthetic(QuestionType::Direct, "when is the deploy", "r000000000");
        question.split = Some(Split::Tune);
        let error = v2_question_rules(&file, &v1, &v2_set(vec![question])).unwrap_err();
        assert!(error.contains("has no origin"), "{error}");
    }

    #[test]
    fn v2_reused_v1_questions_are_tune_and_really_from_v1() {
        let file = fixture_file();
        let v1 = questions().unwrap();
        let reused = v1.questions[0].clone();

        let mut question = reused.clone();
        question.split = Some(Split::Hold);
        question.origin = Some(Origin::V1);
        let error = v2_question_rules(&file, &v1, &v2_set(vec![question])).unwrap_err();
        assert!(error.contains("must be tune"), "{error}");

        let mut question = reused.clone();
        question.split = Some(Split::Tune);
        question.origin = Some(Origin::V1);
        question.text = "a question that is not in v1".to_string();
        let error = v2_question_rules(&file, &v1, &v2_set(vec![question])).unwrap_err();
        assert!(error.contains("is not in questions v1"), "{error}");

        let mut question = reused;
        question.split = Some(Split::Tune);
        question.origin = Some(Origin::New);
        let error = v2_question_rules(&file, &v1, &v2_set(vec![question])).unwrap_err();
        assert!(error.contains("is in questions v1"), "{error}");
    }

    #[test]
    fn v2_paraphrases_need_a_language_and_reuse_no_title_word() {
        let file = fixture_file();
        let v1 = questions().unwrap();
        let mut paraphrase = synthetic(
            QuestionType::Paraphrased,
            "when do widgets deploys happen",
            "r000000000",
        );
        paraphrase.split = Some(Split::Tune);
        paraphrase.origin = Some(Origin::New);
        let error = v2_question_rules(&file, &v1, &v2_set(vec![paraphrase.clone()])).unwrap_err();
        assert!(error.contains("has no lang"), "{error}");

        let mut direct = synthetic(QuestionType::Direct, "some direct question", "r000000000");
        direct.split = Some(Split::Tune);
        direct.origin = Some(Origin::New);
        direct.lang = Some(Lang::En);
        let error = v2_question_rules(&file, &v1, &v2_set(vec![direct])).unwrap_err();
        assert!(error.contains("only paraphrased questions"), "{error}");

        let mut offending = paraphrase.clone();
        offending.lang = Some(Lang::En);
        let error = v2_question_rules(&file, &v1, &v2_set(vec![offending.clone()])).unwrap_err();
        assert!(error.contains("when do widgets deploys happen"), "{error}");
        assert!(error.contains("deploys"), "{error}");
        assert!(error.contains("widgets"), "{error}");

        let mut second = synthetic(
            QuestionType::Paraphrased,
            "when do mondays start",
            "r000000000",
        );
        second.split = Some(Split::Tune);
        second.origin = Some(Origin::New);
        second.lang = Some(Lang::En);
        let error =
            v2_question_rules(&file, &v1, &v2_set(vec![offending, second.clone()])).unwrap_err();
        assert!(error.contains("when do widgets deploys happen"), "{error}");
        assert!(error.contains("when do mondays start"), "{error}");
    }

    fn cross_language(questions: &mut Vec<Question>, count: usize, lang: Lang) {
        for _ in 0..count {
            let index = questions.len();
            let mut question = synthetic(
                QuestionType::Paraphrased,
                &format!("q{index}"),
                "r000000000",
            );
            question.split = Some(Split::Hold);
            question.origin = Some(Origin::New);
            question.lang = Some(lang);
            questions.push(question);
        }
    }

    fn english_paraphrases(questions: &mut Vec<Question>, count: usize) {
        for _ in 0..count {
            let index = questions.len();
            let mut question = synthetic(
                QuestionType::Paraphrased,
                &format!("q{index}"),
                "r000000000",
            );
            question.split = Some(Split::Hold);
            question.origin = Some(Origin::New);
            question.lang = Some(Lang::En);
            questions.push(question);
        }
    }

    #[test]
    fn v2_needs_twelve_cross_language_and_fifteen_hold_paraphrases() {
        let mut questions = Vec::new();
        cross_language(&mut questions, 4, Lang::Id);
        cross_language(&mut questions, 4, Lang::Es);
        cross_language(&mut questions, 3, Lang::De);
        english_paraphrases(&mut questions, 4);
        let error = v2_counts(&v2_set(questions)).unwrap_err();
        assert!(error.contains("only 11 cross-language"), "{error}");

        let mut questions = Vec::new();
        cross_language(&mut questions, 4, Lang::Id);
        cross_language(&mut questions, 4, Lang::Es);
        cross_language(&mut questions, 4, Lang::De);
        english_paraphrases(&mut questions, 2);
        let error = v2_counts(&v2_set(questions)).unwrap_err();
        assert!(error.contains("only 14 hold"), "{error}");

        let mut questions = Vec::new();
        cross_language(&mut questions, 6, Lang::Id);
        cross_language(&mut questions, 6, Lang::Es);
        english_paraphrases(&mut questions, 3);
        let error = v2_counts(&v2_set(questions)).unwrap_err();
        assert!(
            error.contains("no paraphrased question in German"),
            "{error}"
        );

        let mut questions = Vec::new();
        cross_language(&mut questions, 4, Lang::Id);
        cross_language(&mut questions, 4, Lang::Es);
        cross_language(&mut questions, 4, Lang::De);
        english_paraphrases(&mut questions, 3);
        v2_counts(&v2_set(questions)).unwrap();
    }

    #[test]
    #[ignore = "needs CK_TEST_MODEL_DIR with the real model"]
    fn questions_v2_on_the_real_model() {
        let Ok(dir) = std::env::var("CK_TEST_MODEL_DIR") else {
            println!("CK_TEST_MODEL_DIR is not set; skipping the real-model v2 measurement");

            return;
        };
        let load = || {
            crate::embedding::e5::load(std::path::Path::new(&dir), &crate::embedding::e5::E5_SMALL)
                .unwrap()
        };
        let v1 = run(Arc::new(load()), questions().unwrap()).unwrap();
        let v2 = run(Arc::new(load()), questions_v2().unwrap()).unwrap();
        let v1_text = render(&v1);
        let v2_text = render(&v2);
        println!("{v1_text}\n{v2_text}");
        let expected = "type           questions  keyword@1  keyword@5  hybrid@1  hybrid@5
exact_id             10       1.00       1.00      1.00      1.00
alias                10       1.00       1.00      1.00      1.00
relationship         10       0.50       0.70      0.60      0.90
direct               15       0.87       0.93      0.93      1.00
paraphrased          30       0.33       0.43      0.50      0.97
time_scoped          10       1.00       1.00      0.90      1.00
superseded           10       0.20       0.30      0.90      1.00
unseen_topic         10       0.90       0.90      1.00      1.00
all                 105       0.66       0.72      0.79      0.98";
        let table: Vec<&str> = v1_text.lines().skip(1).take(10).collect();
        assert_eq!(table.join("\n"), expected);
    }
}
