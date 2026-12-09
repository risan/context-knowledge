use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use crate::api::{ClaimRequest, ProviderOffer, StepOutcome, StepResult};
use crate::client::{Client, ClientError};
use crate::config::{EmbeddingConfig, EmbeddingModel};
use crate::embedding::e5::E5_SMALL;
use crate::eval;
use crate::model::{Action, Change, Harness, RecordContent, RecordState, Source, Turn};
use crate::store::portable::RecordHistory;
use crate::store::sessions::SessionMeta;
use crate::store::{Store, StoredRecord};

pub const R8_RECORDS: i64 = 50_000;
pub const R8_SEARCHES: usize = 200;
const R8_PEAK_BYTES: u64 = 300 * 1024 * 1024;
const R8_P95_MS: f64 = 100.0;
pub const READY_WAIT: Duration = Duration::from_secs(3 * 3600);

pub fn waiting_line(embedding: &crate::api::EmbeddingStatus) -> String {
    format!(
        "waiting for embeddings: {}; {} indexed, {} pending",
        embedding.state.as_str(),
        embedding.indexed,
        embedding.pending
    )
}

#[derive(Debug)]
pub struct Prepared {
    pub db: PathBuf,
    pub config: PathBuf,
    pub token: String,
}

pub fn prepare(
    dir: &Path,
    listen: &str,
    records: usize,
    embedding: &EmbeddingConfig,
    report: &mut dyn FnMut(String),
) -> Result<Prepared, String> {
    let db = dir.join("ck.db");
    if db.exists() {
        return Err(format!(
            "{} exists; ck bench prepare builds a new bench store",
            db.display()
        ));
    }
    let address: std::net::SocketAddr = listen
        .parse()
        .map_err(|_| format!("invalid listen address {listen:?}: expected ip:port"))?;
    crate::config::check_listen_address(&address)?;

    let (fixture, fixture_histories) = eval::fixture_histories()?;
    if records < fixture.records.len() {
        return Err(format!(
            "{records} records is fewer than the fixture's {}",
            fixture.records.len()
        ));
    }
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    let mut store =
        Store::open(&db).map_err(|error| format!("cannot open the bench store: {error}"))?;
    let questions = eval::questions()?;
    let filler = Filler::new(
        records - fixture.records.len(),
        &fixture,
        &fixture_histories,
        &questions,
        Timestamp::now(),
    );
    let histories = fixture_histories.into_iter().map(Ok).chain(filler.map(Ok));
    store
        .import_histories(histories, false)
        .map_err(|error| error.to_string())?;
    let token = store
        .add_device("bench")
        .map_err(|error| format!("cannot add the bench device: {error}"))?;

    let now = Timestamp::now();
    let meta = SessionMeta {
        harness: Harness::Claude,
        native_id: "ck-bench".to_string(),
        parent: None,
        cwd: "/ck-bench".to_string(),
        repo: None,
        started_at: now - SignedDuration::from_hours(2),
    };
    let turns = bench_turns(now - SignedDuration::from_hours(2), &questions);
    store
        .append_turns(
            "bench",
            &meta,
            0,
            &turns,
            now - SignedDuration::from_hours(1),
        )
        .map_err(|error| format!("cannot append the bench session: {error}"))?;

    let config = dir.join("server.toml");
    std::fs::write(&config, bench_config(&db, listen, embedding))
        .map_err(|error| format!("cannot write {}: {error}", config.display()))?;

    report(format!(
        "prepared {records} records, 1 session (400 turns) in {}",
        dir.display()
    ));
    report(format!("device token: {token}"));
    report(format!("next: ck serve --config {}", config.display()));
    report(format!(
        "then on a client: CK_SERVER=http://{listen} CK_TOKEN=<token> ck bench run"
    ));

    Ok(Prepared { db, config, token })
}

fn bench_config(db: &Path, listen: &str, embedding: &EmbeddingConfig) -> String {
    let mut text = format!(
        "listen = [\"{listen}\"]\ndb = \"{}\"\n\n[jobs]\nsettle_minutes = 0\npoll_secs = 1\n\n[embedding]\nmodel = \"{}\"\n",
        db.display(),
        embedding.model.name()
    );
    match &embedding.model {
        EmbeddingModel::TestHash { concepts } => {
            if !concepts.is_empty() {
                let groups: Vec<String> = concepts
                    .iter()
                    .map(|group| {
                        format!(
                            "[{}]",
                            group
                                .iter()
                                .map(|word| format!("{word:?}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })
                    .collect();
                text.push_str(&format!("concepts = [{}]\n", groups.join(", ")));
            }
        }
        EmbeddingModel::E5Small => {
            text.push_str(&format!(
                "dir = {:?}\n",
                embedding.dir.display().to_string()
            ));
        }
        EmbeddingModel::None => {}
    }
    text
}

fn bench_turns(started_at: Timestamp, questions: &eval::QuestionSet) -> Vec<Turn> {
    let words: Vec<String> = questions
        .questions
        .iter()
        .flat_map(|question| question.text.split_whitespace().map(str::to_string))
        .collect();
    let mut turns = Vec::with_capacity(400);
    for index in 0..400 {
        let mut text = "ck bench filler. ".to_string();
        while text.len() < 1_200 + "ck bench filler. ".len() {
            for word in words.iter().cycle().skip(index * 7) {
                if text.len() >= 1_200 + (index % 600) + "ck bench filler. ".len() {
                    break;
                }
                text.push_str(word);
                text.push(' ');
            }
        }
        turns.push(Turn {
            author: if index % 2 == 0 {
                crate::model::Author::User
            } else {
                crate::model::Author::Assistant
            },
            at: Some(started_at + SignedDuration::from_secs(index as i64 * 10)),
            text: text.trim_end().to_string(),
        });
    }

    turns
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> SplitMix64 {
        SplitMix64 { state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);

        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn range(&mut self, low: u64, high: u64) -> u64 {
        low + self.below(high - low + 1)
    }
}

struct Filler {
    remaining: usize,
    rng: SplitMix64,
    vocab: Vec<String>,
    cumulative: Vec<f64>,
    used_ids: std::collections::HashSet<String>,
    now: Timestamp,
}

impl Filler {
    fn new(
        count: usize,
        fixture: &eval::Fixture,
        fixture_histories: &[RecordHistory],
        questions: &eval::QuestionSet,
        now: Timestamp,
    ) -> Filler {
        let mut texts: Vec<&str> = Vec::new();
        for history in fixture_histories {
            for version in &history.versions {
                let content = &version.state.content;
                texts.push(&content.title);
                texts.push(&content.body);
                texts.extend(content.aliases.iter().map(String::as_str));
            }
        }
        texts.extend(
            questions
                .questions
                .iter()
                .map(|question| question.text.as_str()),
        );
        let mut words = BTreeSet::new();
        for text in texts {
            for word in text.split(|character: char| !character.is_alphanumeric()) {
                if !word.is_empty() {
                    words.insert(word.to_lowercase());
                }
            }
        }
        let mut rng = SplitMix64::new(42);
        let syllables = [
            "ka", "lo", "mi", "ra", "ten", "vor", "sil", "dan", "pol", "qui", "ber", "sor", "tal",
            "nov", "gis", "mar", "hel", "ron", "tav", "zen", "cal", "dor", "fin", "gar", "hul",
            "jom", "kel", "lus", "mel", "nur", "pel", "rin", "sab", "tor", "vul", "wer", "yan",
            "zil", "orn", "eth",
        ];
        let mut pseudo = BTreeSet::new();
        while pseudo.len() < 20_000 {
            let parts = rng.range(2, 4);
            let mut word = String::new();
            for _ in 0..parts {
                word.push_str(syllables[rng.below(syllables.len() as u64) as usize]);
            }
            pseudo.insert(word);
        }
        let function = [
            "the", "a", "of", "to", "and", "in", "is", "it", "for", "on", "with", "as", "at", "by",
            "from", "that", "this", "be", "are", "was", "or", "an", "not", "we", "you", "they",
            "can", "will", "all", "but",
        ];
        let mut vocab: Vec<String> = function.iter().map(|word| word.to_string()).collect();
        let mut rest: Vec<String> = words.into_iter().collect();
        rest.extend(pseudo);
        for index in (1..rest.len()).rev() {
            let swap = rng.below(index as u64 + 1) as usize;
            rest.swap(index, swap);
        }
        vocab.extend(rest);
        let mut cumulative = Vec::with_capacity(vocab.len());
        let mut total = 0.0;
        for rank in 0..vocab.len() {
            total += 1.0 / ((rank + 1) as f64).powf(1.07);
            cumulative.push(total);
        }

        Filler {
            remaining: count,
            rng,
            vocab,
            cumulative,
            used_ids: fixture.records.keys().cloned().collect(),
            now,
        }
    }

    fn word(&mut self) -> String {
        let target = self.rng.next() as f64 / u64::MAX as f64 * self.cumulative.last().unwrap();
        let index = self
            .cumulative
            .partition_point(|weight| *weight < target)
            .min(self.vocab.len() - 1);

        self.vocab[index].clone()
    }

    fn body(&mut self) -> String {
        let target = self.rng.range(200, 2_000) as usize;
        let mut body = String::new();
        while body.len() < target {
            let words = self.rng.range(6, 18);
            for _ in 0..words {
                if !body.is_empty() {
                    body.push(' ');
                }
                body.push_str(&self.word());
            }
            body.push_str(". ");
        }

        // Fixture words can be non-ASCII, so the cut must land on a char boundary.
        let mut cut = target.min(body.len());
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }

        body.truncate(cut);
        while !body.ends_with(|character: char| character.is_whitespace() || character == '.') {
            body.pop();
        }

        // The store trims trailing whitespace, so measure the body without it.
        let kept = body.trim_end().len();
        body.truncate(kept);
        while body.len() < 200 {
            body.push_str(" filler");
        }

        body
    }

    fn id(&mut self) -> String {
        loop {
            let id = crate::ids::new_id();
            if self.used_ids.insert(id.clone()) {
                return id;
            }
        }
    }
}

impl Iterator for Filler {
    type Item = RecordHistory;

    fn next(&mut self) -> Option<RecordHistory> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        let id = self.id();
        let mut title_words = Vec::new();
        for _ in 0..self.rng.range(3, 8) {
            title_words.push(self.word());
        }
        let title = title_words.join(" ");
        let body = self.body();
        let scope = if self.rng.below(100) < 70 {
            "global".to_string()
        } else {
            format!("github.com/bench/repo{}", self.rng.range(1, 5))
        };
        let roll = self.rng.below(100);
        let status = if roll < 80 {
            crate::model::Status::Unverified
        } else if roll < 92 {
            crate::model::Status::Confirmed
        } else if roll < 97 {
            crate::model::Status::Outdated
        } else {
            crate::model::Status::Archived
        };
        let aliases = if self.rng.below(100) < 20 {
            vec![self.word()]
        } else {
            Vec::new()
        };
        let content = RecordContent {
            kind: "fact".to_string(),
            title,
            body,
            aliases,
            scope,
            valid_from: None,
            valid_until: None,
        }
        .normalize()
        .expect("generated filler is valid");
        let created_at =
            self.now - SignedDuration::from_secs(self.rng.below(365 * 24 * 60 * 60) as i64);
        let state = RecordState {
            content,
            status,
            sources: vec![Source::Owner {
                note: Some("ck bench filler".to_string()),
                added_at: created_at,
            }],
            links: Vec::new(),
        };

        Some(RecordHistory {
            id: id.clone(),
            created_at,
            versions: vec![StoredRecord {
                id,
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
        })
    }
}

pub struct ScopeDirs {
    root: PathBuf,
    dirs: BTreeMap<Option<String>, PathBuf>,
}

impl ScopeDirs {
    pub fn create(repos: &BTreeSet<Option<String>>) -> Result<ScopeDirs, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("ck-bench-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&root)
            .map_err(|error| format!("cannot create {}: {error}", root.display()))?;
        let mut dirs = BTreeMap::new();
        for (index, repo) in repos.iter().enumerate() {
            let dir = match repo {
                Some(_) => root.join(index.to_string()),
                None => root.join("global"),
            };
            std::fs::create_dir(&dir)
                .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
            git(&dir, &["init", "-q"])?;
            if let Some(repo) = repo {
                git(
                    &dir,
                    &["remote", "add", "origin", &format!("https://{repo}.git")],
                )?;
            }
            let detected = detect_identity(&dir)?;
            if &detected != repo {
                return Err(format!(
                    "bench scope dir {} resolves to {}, expected {}",
                    dir.display(),
                    detected.as_deref().unwrap_or("no repo"),
                    repo.as_deref().unwrap_or("no repo")
                ));
            }
            dirs.insert(repo.clone(), dir);
        }

        Ok(ScopeDirs { root, dirs })
    }

    pub fn dir(&self, repo: &Option<String>) -> &Path {
        &self.dirs[repo]
    }
}

impl Drop for ScopeDirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<(), String> {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    Ok(())
}

fn detect_identity(dir: &Path) -> Result<Option<String>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "-v"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let mut fields = line.split('\t');
        let Some(name) = fields.next() else {
            continue;
        };
        let Some(rest) = fields.next() else {
            continue;
        };
        if name != "origin" || !rest.trim_end().ends_with("(fetch)") {
            continue;
        }
        let url = rest.trim_end().trim_end_matches("(fetch)").trim();

        return Ok(crate::repo::normalize_remote(url));
    }

    Ok(None)
}

#[derive(Default)]
pub struct WorkerTally {
    pub steps: usize,
    pub errors: usize,
    pub first_error: Option<String>,
}

pub fn tally(tally: &mut WorkerTally, result: Result<StepOutcome, ClientError>, measuring: bool) {
    if !measuring {
        return;
    }
    match result {
        Ok(outcome) if outcome.state != crate::api::JobState::Failed => tally.steps += 1,
        Ok(outcome) => {
            tally.errors += 1;
            tally
                .first_error
                .get_or_insert_with(|| format!("job {} failed: {}", outcome.job, outcome.message));
        }
        Err(error) => {
            tally.errors += 1;
            tally
                .first_error
                .get_or_insert_with(|| format!("{error:?}"));
        }
    }
}

pub struct BenchReport {
    pub searches: usize,
    pub errors: usize,
    pub first_error: Option<String>,
    pub empty: usize,
    pub fallbacks: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub rss_bytes: u64,
    pub peak_rss_bytes: u64,
    pub records: i64,
    pub model: String,
    pub steps: usize,
    pub worker_errors: usize,
    pub first_worker_error: Option<String>,
    pub job_active: bool,
    pub jobs_failed: i64,
    pub findings: usize,
    pub overlapping_submits: usize,
    pub overlapping_findings: usize,
}

pub fn percentiles(mut values: Vec<f64>) -> (f64, f64, f64) {
    values.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let nearest = |fraction: f64| -> f64 {
        if values.is_empty() {
            return 0.0;
        }
        let index = ((fraction * values.len() as f64).ceil() as usize).saturating_sub(1);

        values[index.min(values.len() - 1)]
    };

    (
        nearest(0.5),
        nearest(0.95),
        values.last().copied().unwrap_or(0.0),
    )
}

pub fn run(
    client: &Client,
    searches: usize,
    step: Duration,
    findings: usize,
    report: &mut dyn FnMut(String),
) -> Result<BenchReport, String> {
    let deadline = Instant::now() + READY_WAIT;
    let mut last_wait_report = Instant::now();
    let status = loop {
        let status = client.status().map_err(|error| format!("{error:?}"))?;
        let Some(embedding) = &status.embedding else {
            return Err("the server predates hybrid search".to_string());
        };
        match embedding.state {
            crate::api::EmbeddingState::Ready if embedding.pending == 0 => break status,
            crate::api::EmbeddingState::Disabled
            | crate::api::EmbeddingState::Missing
            | crate::api::EmbeddingState::Failed => {
                return Err(format!(
                    "embedding is not ready: {} ({})",
                    embedding.state.as_str(),
                    embedding.error.clone().unwrap_or_default()
                ));
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "embedding did not become ready within 3 h ({} indexed, {} pending); the server keeps indexing, so run ck bench run again",
                embedding.indexed, embedding.pending
            ));
        }
        if last_wait_report.elapsed() >= Duration::from_secs(60) {
            report(waiting_line(embedding));
            last_wait_report = Instant::now();
        }
        std::thread::sleep(Duration::from_secs(1));
    };

    let job_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = client.status().map_err(|error| format!("{error:?}"))?;
        if status.jobs.counts.pending + status.jobs.counts.running >= 1 {
            break;
        }
        if Instant::now() >= job_deadline {
            return Err("no extraction job is waiting; run ck bench prepare".to_string());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let failure_events_before = status.jobs.failure_events;

    let questions = eval::questions()?;
    if questions.questions.is_empty() {
        return Err("the eval question set is empty".to_string());
    }
    let search_list: Vec<eval::Question> = (0..searches)
        .map(|index| questions.questions[index % questions.questions.len()].clone())
        .collect();
    let repos: BTreeSet<Option<String>> = search_list
        .iter()
        .map(|question| question.repo.clone())
        .collect();
    let scope_dirs = ScopeDirs::create(&repos)?;

    let stop = Arc::new(AtomicBool::new(false));
    let measuring = Arc::new(AtomicBool::new(false));
    let claimed = Arc::new(AtomicBool::new(false));
    let worker_steps = Arc::new(AtomicUsize::new(0));
    let worker_errors = Arc::new(AtomicUsize::new(0));
    let first_worker_error = Arc::new(std::sync::Mutex::new(None));
    let overlapping_submits = Arc::new(AtomicUsize::new(0));
    let overlapping_findings = Arc::new(AtomicUsize::new(0));
    let words: Vec<String> = questions
        .questions
        .iter()
        .flat_map(|question| question.text.split_whitespace().map(str::to_string))
        .collect();
    let worker = {
        let client = client.duplicate();
        let stop = Arc::clone(&stop);
        let measuring = Arc::clone(&measuring);
        let claimed = Arc::clone(&claimed);
        let steps = Arc::clone(&worker_steps);
        let errors = Arc::clone(&worker_errors);
        let first_error = Arc::clone(&first_worker_error);
        let overlapping_submits = Arc::clone(&overlapping_submits);
        let overlapping_findings = Arc::clone(&overlapping_findings);
        std::thread::spawn(move || {
            let mut worker_tally = WorkerTally::default();
            let mut claims = first_claim_number();
            while !stop.load(Ordering::SeqCst) {
                let request = ClaimRequest {
                    providers: vec![ProviderOffer {
                        name: "bench".to_string(),
                        max_input_chars: 32_000,
                    }],
                    repos: Vec::new(),
                };
                match resend_while_preparing(&stop, || client.claim_step(&request)) {
                    Ok(response) => {
                        let Some(claimed_step) = response.step else {
                            sleep_slices(&stop, 200);
                            continue;
                        };
                        claimed.store(true, Ordering::SeqCst);
                        let mut slices = step.as_millis() / 100;
                        while slices > 0 && !stop.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(100));
                            slices -= 1;
                        }
                        claims += 1;
                        let step_findings = if claimed_step.step == "extract" {
                            findings
                        } else {
                            0
                        };
                        let output = if claimed_step.step == "extract" {
                            bench_extract_output(findings, claimed_step.job, claims, &words)
                        } else {
                            match bench_judge_output(&claimed_step.prompt) {
                                Ok(output) => output,
                                Err(error) => {
                                    worker_tally.errors += 1;
                                    worker_tally
                                        .first_error
                                        .get_or_insert_with(|| error.clone());
                                    errors.store(worker_tally.errors, Ordering::SeqCst);
                                    let mut slot = first_error
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    slot.get_or_insert_with(|| error);
                                    sleep_slices(&stop, 200);
                                    continue;
                                }
                            }
                        };
                        let was_measuring = measuring.load(Ordering::SeqCst);
                        let step_result = StepResult {
                            lease: claimed_step.lease,
                            output,
                            usage: None,
                            answered: None,
                        };
                        let result = resend_while_preparing(&stop, || {
                            client.submit_step(claimed_step.job, &step_result)
                        });
                        if was_measuring
                            && measuring.load(Ordering::SeqCst)
                            && step_findings > 0
                            && result.is_ok()
                        {
                            overlapping_submits.fetch_add(1, Ordering::SeqCst);
                            overlapping_findings.fetch_add(step_findings, Ordering::SeqCst);
                        }
                        tally(&mut worker_tally, result, measuring.load(Ordering::SeqCst));
                        steps.store(worker_tally.steps, Ordering::SeqCst);
                        errors.store(worker_tally.errors, Ordering::SeqCst);
                        if let Some(first) = &worker_tally.first_error {
                            let mut slot = first_error
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            slot.get_or_insert_with(|| first.clone());
                        }
                    }
                    Err(error) => {
                        if measuring.load(Ordering::SeqCst) {
                            worker_tally.errors += 1;
                            worker_tally
                                .first_error
                                .get_or_insert_with(|| format!("{error:?}"));
                            errors.store(worker_tally.errors, Ordering::SeqCst);
                            if let Some(first) = &worker_tally.first_error {
                                let mut slot = first_error
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                slot.get_or_insert_with(|| first.clone());
                            }
                        }
                        sleep_slices(&stop, 200);
                    }
                }
            }
        })
    };

    let claim_deadline = Instant::now() + Duration::from_secs(30);
    while !claimed.load(Ordering::SeqCst) {
        if Instant::now() >= claim_deadline {
            stop.store(true, Ordering::SeqCst);
            let _ = worker.join();

            return Err("the bench worker could not claim an extraction step".to_string());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    measuring.store(true, Ordering::SeqCst);

    report(format!("timing {searches} searches"));
    let exe = std::env::current_exe().map_err(|error| format!("cannot find ck: {error}"))?;
    let mut times = Vec::with_capacity(search_list.len());
    let mut errors = 0;
    let mut first_error = None;
    let mut empty = 0;
    let mut fallbacks = 0;
    for question in &search_list {
        let start = Instant::now();
        let output = Command::new(&exe)
            .current_dir(scope_dirs.dir(&question.repo))
            .args(["search", "--json", "--", &question.text])
            .stdin(Stdio::null())
            .output();
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        times.push(elapsed);
        let output = match output {
            Ok(output) => output,
            Err(error) => {
                errors += 1;
                first_error.get_or_insert_with(|| format!("cannot run ck search: {error}"));
                continue;
            }
        };
        let code = output.status.code().unwrap_or(-1);
        if code == 1 {
            empty += 1;
        } else if code != 0 {
            errors += 1;
            let stderr = String::from_utf8_lossy(&output.stderr);
            first_error.get_or_insert_with(|| {
                stderr
                    .lines()
                    .next()
                    .unwrap_or("ck search failed")
                    .to_string()
            });
            continue;
        }
        let body: Value = match serde_json::from_slice(&output.stdout) {
            Ok(body) => body,
            Err(error) => {
                errors += 1;
                first_error.get_or_insert_with(|| format!("not a JSON search answer: {error}"));
                continue;
            }
        };
        if body["repo"].as_str() != question.repo.as_deref() {
            errors += 1;
            first_error.get_or_insert_with(|| {
                format!(
                    "search ran in scope {:?}, expected {:?}",
                    body["repo"], question.repo
                )
            });
            continue;
        }
        if body["fallback"] == true {
            fallbacks += 1;
        }
    }
    measuring.store(false, Ordering::SeqCst);

    let status = client.status().map_err(|error| format!("{error:?}"))?;
    let job_active = status.jobs.counts.pending + status.jobs.counts.running >= 1;
    let jobs_failed = status.jobs.failure_events - failure_events_before;
    let records = status.records.total;
    let model = status
        .embedding
        .as_ref()
        .map(|embedding| embedding.model.clone())
        .unwrap_or_default();
    let process = status.process.clone().unwrap_or(crate::api::ProcessStatus {
        rss_bytes: 0,
        peak_rss_bytes: 0,
    });

    stop.store(true, Ordering::SeqCst);
    let _ = worker.join();
    let steps = worker_steps.load(Ordering::SeqCst);
    let worker_errors = worker_errors.load(Ordering::SeqCst);
    let first_worker_error = first_worker_error
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let (p50_ms, p95_ms, max_ms) = percentiles(times);

    Ok(BenchReport {
        searches,
        errors,
        first_error,
        empty,
        fallbacks,
        p50_ms,
        p95_ms,
        max_ms,
        rss_bytes: process.rss_bytes,
        peak_rss_bytes: process.peak_rss_bytes,
        records,
        model,
        steps,
        worker_errors,
        first_worker_error,
        job_active,
        jobs_failed,
        findings,
        overlapping_submits: overlapping_submits.load(Ordering::SeqCst),
        overlapping_findings: overlapping_findings.load(Ordering::SeqCst),
    })
}

/// One extract answer with `findings` new findings of about 1 000 chars each.
pub fn bench_extract_output(findings: usize, job: i64, claim: usize, words: &[String]) -> String {
    let mut items = Vec::with_capacity(findings);
    for index in 0..findings {
        let mut body = String::new();
        let offset = (claim * 37 + index * 53) % words.len().max(1);
        while body.len() < 1_000 {
            for word in words.iter().cycle().skip(offset) {
                if body.len() >= 1_000 {
                    break;
                }
                body.push_str(word);
                body.push(' ');
            }
        }
        items.push(serde_json::json!({
            "kind": "fact",
            "title": format!("ck bench finding {job}-{claim}-{index}"),
            "body": body.trim_end(),
            "aliases": [],
            "valid_from": null,
            "valid_until": null,
            "links": [],
            "quotes": [{"turn": 0, "text": "ck bench filler", "states_fact": true}],
        }));
    }

    serde_json::json!({"summary": "ck bench extraction step", "findings": items}).to_string()
}

/// A judge answer naming every listed finding `new`.
pub fn bench_judge_output(prompt: &str) -> Result<String, String> {
    let prompt: serde_json::Value = serde_json::from_str(prompt)
        .map_err(|error| format!("the judge prompt is not JSON: {error}"))?;
    let findings = prompt["findings"]
        .as_array()
        .ok_or_else(|| "the judge prompt has no findings".to_string())?;
    let decisions: Vec<serde_json::Value> = findings
        .iter()
        .map(|item| {
            serde_json::json!({
                "finding": item["finding"],
                "relation": "new",
                "record": null,
            })
        })
        .collect();

    Ok(serde_json::json!({"decisions": decisions}).to_string())
}

/// Sends a claim or submit again after 200 ms while the server answers
/// `preparing` (D38, D39); that answer is not a worker error.
pub fn resend_while_preparing<T>(
    stop: &AtomicBool,
    mut call: impl FnMut() -> Result<T, ClientError>,
) -> Result<T, ClientError> {
    loop {
        match call() {
            Err(ClientError::Preparing(message)) if !stop.load(Ordering::SeqCst) => {
                sleep_slices(stop, 200);
                if stop.load(Ordering::SeqCst) {
                    return Err(ClientError::Preparing(message));
                }
            }
            other => return other,
        }
    }
}

/// Claim numbers start from the run's start time, so a later run against the
/// same job submits new, unprepared finding texts (D39).
fn first_claim_number() -> usize {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);

    usize::try_from(millis).unwrap_or(0) * 1_000
}

fn sleep_slices(stop: &AtomicBool, millis: u64) {
    let slices = millis.div_ceil(100);
    for _ in 0..slices {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn r8_shortfalls(report: &BenchReport) -> Vec<String> {
    let mut shortfalls = Vec::new();
    if report.records < R8_RECORDS {
        shortfalls.push(format!(
            "the store has {} records; R8 needs {R8_RECORDS}",
            report.records
        ));
    }
    if report.searches < R8_SEARCHES {
        shortfalls.push(format!(
            "{} searches; R8 needs {R8_SEARCHES}",
            report.searches
        ));
    }
    let pinned = format!(
        "{}@{}/{}",
        E5_SMALL.name,
        &E5_SMALL.revision[..7],
        E5_SMALL.dims
    );
    if report.model != pinned {
        shortfalls.push(format!("model {} is not the pinned {pinned}", report.model));
    }
    if report.errors > 0 {
        shortfalls.push(format!(
            "{} searches failed: {}",
            report.errors,
            report.first_error.clone().unwrap_or_default()
        ));
    }
    if report.fallbacks > 0 {
        shortfalls.push(format!(
            "{} searches fell back to keywords",
            report.fallbacks
        ));
    }
    if report.worker_errors > 0 {
        shortfalls.push(format!(
            "the extraction worker had {} errors: {}",
            report.worker_errors,
            report.first_worker_error.clone().unwrap_or_default()
        ));
    }
    if report.steps == 0 {
        shortfalls.push("no extraction step was submitted during the searches".to_string());
    }
    if report.jobs_failed > 0 {
        shortfalls.push(format!(
            "{} extraction jobs failed during the run",
            report.jobs_failed
        ));
    }
    if !report.job_active {
        shortfalls
            .push("no extraction job was pending or running when the searches ended".to_string());
    }
    if report.findings == 0 {
        shortfalls.push(
            "the extraction worker submitted no findings (--findings 0 is a baseline)".to_string(),
        );
    }
    if report.findings > 0 && report.overlapping_submits == 0 {
        shortfalls.push("no findings were embedded during the searches".to_string());
    }

    shortfalls
}

/// A peak of 0 means the server reported no memory; unknown memory never meets R8.
pub fn target_met(report: &BenchReport) -> bool {
    report.p95_ms < R8_P95_MS && report.peak_rss_bytes > 0 && report.peak_rss_bytes < R8_PEAK_BYTES
}

pub fn render(report: &BenchReport) -> String {
    let mut text = format!(
        "searches: {} ({} errors, {} without results, {} keyword fallbacks); p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms\n",
        report.searches,
        report.errors,
        report.empty,
        report.fallbacks,
        report.p50_ms,
        report.p95_ms,
        report.max_ms
    );
    text.push_str(&format!(
        "server memory: {:.1} MB resident, peak {:.1} MB\n",
        report.rss_bytes as f64 / (1024.0 * 1024.0),
        report.peak_rss_bytes as f64 / (1024.0 * 1024.0)
    ));
    text.push_str(&format!(
        "store: {} records; embedding {} ready\n",
        report.records, report.model
    ));
    let overlap = if report.overlapping_submits > 0 {
        format!(
            ", {} submits with {} findings overlapping",
            report.overlapping_submits, report.overlapping_findings
        )
    } else {
        String::new()
    };
    text.push_str(&format!(
        "extraction: {} steps during the searches ({} worker errors){overlap}; job running at the end: {}; failed jobs: {}\n",
        report.steps,
        report.worker_errors,
        if report.job_active { "yes" } else { "no" },
        report.jobs_failed
    ));
    text.push_str(&format!(
        "target (p95 < 100 ms, peak resident < 300 MB): {}\n",
        if target_met(report) { "met" } else { "not met" }
    ));
    let shortfalls = r8_shortfalls(report);
    if shortfalls.is_empty() {
        text.push_str("R8 conditions: met\n");
    } else {
        text.push_str(&format!(
            "R8 conditions: not met: {}\n",
            shortfalls.join("; ")
        ));
    }

    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{EmbeddingStatus, StepOutcome};
    use crate::client::ClientError;

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let values: Vec<f64> = (1..=10).map(|value| value as f64).collect();
        let (p50, p95, max) = percentiles(values);

        assert_eq!(p50, 5.0);
        assert_eq!(p95, 10.0);
        assert_eq!(max, 10.0);

        let values: Vec<f64> = (1..=200).map(|value| value as f64).collect();
        let (p50, p95, _) = percentiles(values);
        assert_eq!(p50, 100.0);
        assert_eq!(p95, 190.0);
    }

    #[test]
    fn filler_vocabulary_has_every_fixture_and_question_word() {
        let (fixture, histories) = eval::fixture_histories().unwrap();
        let questions = eval::questions().unwrap();
        let filler = Filler::new(10, &fixture, &histories, &questions, Timestamp::now());
        let vocab: BTreeSet<&str> = filler.vocab.iter().map(String::as_str).collect();
        let title = &histories[0].versions[0].state.content.title;
        let mut checked = 0;
        for word in title.split(|character: char| !character.is_alphanumeric()) {
            if word.is_empty() {
                continue;
            }

            assert!(
                vocab.contains(word.to_lowercase().as_str()),
                "{word} is missing"
            );
            checked += 1;
        }
        assert!(checked > 0);
        for question in &questions.questions {
            for word in question
                .text
                .split(|character: char| !character.is_alphanumeric())
            {
                if !word.is_empty() {
                    assert!(
                        vocab.contains(word.to_lowercase().as_str()),
                        "{word} is missing"
                    );
                }
            }
        }
    }

    #[test]
    fn filler_is_deterministic_and_bounded() {
        let (fixture, histories) = eval::fixture_histories().unwrap();
        let questions = eval::questions().unwrap();
        let now = Timestamp::now();
        let mut first = Filler::new(2_000, &fixture, &histories, &questions, now);
        let mut second = Filler::new(2_000, &fixture, &histories, &questions, now);
        let mut global = 0;
        let mut unverified = 0;
        let mut total = 0;
        for _ in 0..2_000 {
            let left = first.next().unwrap();
            let right = second.next().unwrap();
            let left_state = &left.versions[0].state;
            let right_state = &right.versions[0].state;
            assert_eq!(left_state.content.title, right_state.content.title);
            let body = left_state.content.body.len();
            assert!((200..=2_000).contains(&body), "{body}");
            assert!(!left_state.content.title.is_empty());
            total += 1;
            if left_state.content.scope == "global" {
                global += 1;
            }
            if left_state.status == crate::model::Status::Unverified {
                unverified += 1;
            }
        }
        let global_share = global as f64 / total as f64;
        let unverified_share = unverified as f64 / total as f64;
        assert!((global_share - 0.70).abs() < 0.03, "{global_share}");
        assert!((unverified_share - 0.80).abs() < 0.03, "{unverified_share}");
    }

    #[test]
    fn prepare_refuses_an_existing_store() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("ck.db"), "existing").unwrap();
        let config = EmbeddingConfig {
            model: EmbeddingModel::TestHash {
                concepts: Vec::new(),
            },
            dir: PathBuf::from("/nonexistent"),
        };

        let error = prepare(temp.path(), "127.0.0.1:7979", 300, &config, &mut |_| {}).unwrap_err();

        assert!(error.contains("exists"), "{error}");
        assert!(error.contains("ck bench prepare"), "{error}");
    }

    #[test]
    fn scope_dirs_resolve_each_question_repo() {
        let mut repos = BTreeSet::new();
        repos.insert(None);
        repos.insert(Some("github.com/acme/widgets".to_string()));
        repos.insert(Some("github.com/acme/billing".to_string()));

        let dirs = ScopeDirs::create(&repos).unwrap();

        for repo in &repos {
            assert_eq!(&detect_identity(dirs.dir(repo)).unwrap(), repo);
        }
        let root = dirs.root.clone();
        assert!(root.exists());
        drop(dirs);
        assert!(!root.exists());
    }

    fn sample_report() -> BenchReport {
        BenchReport {
            searches: 200,
            errors: 0,
            first_error: None,
            empty: 0,
            fallbacks: 0,
            p50_ms: 20.0,
            p95_ms: 50.0,
            max_ms: 80.0,
            rss_bytes: 100 * 1024 * 1024,
            peak_rss_bytes: 150 * 1024 * 1024,
            records: 50_000,
            model: format!(
                "{}@{}/{}",
                E5_SMALL.name,
                &E5_SMALL.revision[..7],
                E5_SMALL.dims
            ),
            steps: 5,
            worker_errors: 0,
            first_worker_error: None,
            job_active: true,
            jobs_failed: 0,
            findings: 10,
            overlapping_submits: 1,
            overlapping_findings: 10,
        }
    }

    #[test]
    fn r8_shortfalls_list_each_unmet_condition() {
        assert!(r8_shortfalls(&sample_report()).is_empty());

        let mut report = sample_report();
        report.records = 49_999;
        assert_eq!(r8_shortfalls(&report).len(), 1);
        assert!(r8_shortfalls(&report)[0].contains("49999"));

        let mut report = sample_report();
        report.searches = 199;
        assert_eq!(r8_shortfalls(&report).len(), 1);

        let mut report = sample_report();
        report.model = "test-hash/0".to_string();
        assert_eq!(r8_shortfalls(&report).len(), 1);

        let mut report = sample_report();
        report.errors = 1;
        report.first_error = Some("boom".to_string());
        assert_eq!(r8_shortfalls(&report).len(), 1);

        let mut report = sample_report();
        report.fallbacks = 2;
        assert_eq!(r8_shortfalls(&report).len(), 1);

        let mut report = sample_report();
        report.worker_errors = 1;
        assert_eq!(r8_shortfalls(&report).len(), 1);

        let mut report = sample_report();
        report.steps = 0;
        assert_eq!(r8_shortfalls(&report).len(), 1);

        let mut report = sample_report();
        report.jobs_failed = 1;
        assert_eq!(r8_shortfalls(&report).len(), 1);

        let mut report = sample_report();
        report.job_active = false;
        assert_eq!(r8_shortfalls(&report).len(), 1);

        let mut report = sample_report();
        report.findings = 0;
        assert_eq!(r8_shortfalls(&report).len(), 1);
        assert!(r8_shortfalls(&report)[0].contains("--findings 0"));

        let mut report = sample_report();
        report.overlapping_submits = 0;
        report.overlapping_findings = 0;
        assert_eq!(r8_shortfalls(&report).len(), 1);
        assert!(r8_shortfalls(&report)[0].contains("no findings were embedded"));

        let mut report = sample_report();
        report.findings = 10;
        report.overlapping_submits = 1;
        report.overlapping_findings = 10;
        assert!(r8_shortfalls(&report).is_empty());
    }

    #[test]
    fn waiting_line_shows_state_and_counts() {
        let embedding = crate::api::EmbeddingStatus {
            model: "multilingual-e5-small@761b726/384".to_string(),
            state: crate::api::EmbeddingState::Indexing,
            error: None,
            dims: Some(384),
            indexed: 1_200,
            pending: 300,
        };

        assert_eq!(
            waiting_line(&embedding),
            "waiting for embeddings: indexing; 1200 indexed, 300 pending"
        );
    }

    #[test]
    fn bench_findings_survive_parsing() {
        let questions = eval::questions().unwrap();
        let turns = bench_turns(Timestamp::now(), &questions);
        let part: Vec<crate::extract::PartTurn> = turns
            .iter()
            .take(3)
            .enumerate()
            .map(|(index, turn)| crate::extract::PartTurn {
                turn: index as i64,
                author: turn.author,
                at: turn.at,
                text: turn.text.clone(),
                shown: None,
            })
            .collect();
        let words: Vec<String> = questions
            .questions
            .iter()
            .flat_map(|question| question.text.split_whitespace().map(str::to_string))
            .collect();
        let first = super::bench_extract_output(10, 1, 1, &words);
        let second = super::bench_extract_output(10, 1, 2, &words);

        let parsed = crate::extract::output::parse_extract(&first, &part, "global").unwrap();
        assert_eq!(parsed.findings.len(), 10);
        assert_eq!(parsed.rejected, 0);
        assert_eq!(parsed.invalid, 0);
        assert_ne!(parsed.findings[0].content.body, {
            let other = crate::extract::output::parse_extract(&second, &part, "global").unwrap();
            other.findings[0].content.body.clone()
        });
    }

    #[test]
    fn bench_judge_output_answers_every_listed_finding() {
        let items = crate::extract::prompt::judge_prompt(&[
            crate::extract::prompt::JudgeItem {
                finding: 0,
                content: &content_for("one"),
                candidates: Vec::new(),
            },
            crate::extract::prompt::JudgeItem {
                finding: 1,
                content: &content_for("two"),
                candidates: Vec::new(),
            },
            crate::extract::prompt::JudgeItem {
                finding: 2,
                content: &content_for("three"),
                candidates: Vec::new(),
            },
        ]);
        let batch: Vec<crate::extract::Listed> = (0..3)
            .map(|index| crate::extract::Listed {
                finding: index,
                set: Vec::new(),
                earlier: Vec::new(),
                handles: Vec::new(),
            })
            .collect();

        let output = super::bench_judge_output(&items).unwrap();
        let decisions = crate::extract::output::parse_judge(&output, &batch).unwrap();

        assert_eq!(decisions.len(), 3);
        for (index, decision) in decisions {
            assert_eq!(decision, crate::extract::Decision::New);
            assert!(index < 3);
        }
    }

    fn content_for(title: &str) -> crate::model::RecordContent {
        crate::model::RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: "body".to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    #[test]
    fn target_met_checks_p95_and_peak() {
        let mut report = sample_report();
        report.p95_ms = 99.9;
        report.peak_rss_bytes = R8_PEAK_BYTES - 1;
        assert!(target_met(&report));
        report.p95_ms = 100.0;
        assert!(!target_met(&report));
        report.p95_ms = 50.0;
        report.peak_rss_bytes = R8_PEAK_BYTES;
        assert!(!target_met(&report));
        report.peak_rss_bytes = 0;
        assert!(!target_met(&report));
    }

    #[test]
    fn preparing_answers_are_resent_not_counted() {
        let stop = AtomicBool::new(false);
        let mut calls = 0;
        let result = resend_while_preparing(&stop, || {
            calls += 1;
            if calls < 3 {
                Err(ClientError::Preparing("still embedding".to_string()))
            } else {
                Ok(calls)
            }
        });
        assert_eq!(result.unwrap(), 3);

        let rejected: Result<(), ClientError> = resend_while_preparing(&stop, || {
            Err(ClientError::Rejected {
                status: 503,
                message: "busy".to_string(),
            })
        });
        assert!(matches!(rejected, Err(ClientError::Rejected { .. })));

        stop.store(true, Ordering::SeqCst);
        let stopped: Result<(), ClientError> = resend_while_preparing(&stop, || {
            Err(ClientError::Preparing("still embedding".to_string()))
        });
        assert!(matches!(stopped, Err(ClientError::Preparing(_))));
    }

    #[test]
    fn a_stop_during_the_wait_sends_nothing_more() {
        let stop = AtomicBool::new(false);
        let mut calls = 0;
        let result: Result<(), ClientError> = std::thread::scope(|scope| {
            let stopper = scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                stop.store(true, Ordering::SeqCst);
            });
            let result = resend_while_preparing(&stop, || {
                calls += 1;
                Err(ClientError::Preparing("still embedding".to_string()))
            });
            stopper.join().unwrap();

            result
        });

        assert!(matches!(result, Err(ClientError::Preparing(_))));
        assert_eq!(calls, 1);
    }

    #[test]
    fn later_runs_number_their_claims_after_earlier_ones() {
        let first = first_claim_number();
        std::thread::sleep(Duration::from_millis(2));
        let second = first_claim_number();
        // A run makes far fewer than 1 000 claims, so two runs never share a title.
        assert!(second >= first + 1_000, "{first} {second}");
        let words = vec!["alpha".to_string(), "beta".to_string()];
        assert_ne!(
            bench_extract_output(1, 7, first + 1, &words),
            bench_extract_output(1, 7, second + 1, &words)
        );
    }

    #[test]
    fn failed_submit_blocks_certification() {
        let mut tally = WorkerTally::default();
        let outcome = StepOutcome {
            job: 1,
            state: crate::api::JobState::Failed,
            step: "extract".to_string(),
            message: "invalid model output".to_string(),
        };
        super::tally(&mut tally, Ok(outcome), true);
        assert_eq!(tally.steps, 0);
        assert_eq!(tally.errors, 1);
        assert!(tally.first_error.unwrap().contains("job 1 failed"));

        let mut tally = WorkerTally::default();
        super::tally(
            &mut tally,
            Err(ClientError::Unreachable("down".to_string())),
            true,
        );
        assert_eq!(tally.steps, 0);
        assert_eq!(tally.errors, 1);

        let mut tally = WorkerTally::default();
        super::tally(
            &mut tally,
            Ok(StepOutcome {
                job: 1,
                state: crate::api::JobState::Done,
                step: "extract".to_string(),
                message: String::new(),
            }),
            false,
        );
        assert_eq!(tally.steps, 0);

        let mut report = sample_report();
        report.worker_errors = 1;
        assert!(!r8_shortfalls(&report).is_empty());
        let mut report = sample_report();
        report.jobs_failed = 1;
        assert!(!r8_shortfalls(&report).is_empty());
        let _ = EmbeddingStatus {
            model: String::new(),
            state: crate::api::EmbeddingState::Ready,
            error: None,
            dims: None,
            indexed: 0,
            pending: 0,
        };
    }
}
