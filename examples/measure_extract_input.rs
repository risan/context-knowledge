//! Measures the extract input of a frozen list of extraction jobs on a scratch
//! copy of a ck database: parts, serialized chars (system + prompt) and a
//! per-job digest of every prompt, without calling any provider.
//!
//! cargo run --example measure_extract_input -- --db <scratch copy> \
//!     --jobs <id,id,...> --keep <K> --max-input-chars 150000 --now <time>
//!
//! The copy is changed (job states, extracted turns, the measured jobs' own
//! progress); never point it at the live database.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use ck::api::ProviderOffer;
use ck::config::{JobSettings, ToolResults};
use ck::store::Store;
use jiff::Timestamp;
use rusqlite::{Connection, params_from_iter};
use sha2::{Digest, Sha256};

const PROVIDER: &str = "measure";
const SUMMARY_CHARS: usize = 1_200;

struct Args {
    db: PathBuf,
    jobs: Vec<i64>,
    keep: usize,
    max_input_chars: usize,
    now: Timestamp,
}

#[derive(Default)]
struct JobTally {
    parts: u64,
    chars: u64,
    over_budget: u64,
    digest: Sha256,
}

fn usage() -> String {
    "usage: measure_extract_input --db <scratch copy> --jobs <id,id,...> --keep <K> \
     --max-input-chars <n> --now <timestamp>"
        .to_string()
}

fn parse_args() -> Result<Args, String> {
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let Some(name) = flag.strip_prefix("--") else {
            return Err(usage());
        };
        let Some(value) = args.next() else {
            return Err(usage());
        };
        values.insert(name.to_string(), value);
    }
    let take = |name: &str| values.get(name).cloned().ok_or_else(usage);

    let jobs = take("jobs")?
        .split(',')
        .map(|id| {
            id.trim()
                .parse::<i64>()
                .map_err(|_| format!("bad job id {id:?}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let keep: usize = take("keep")?
        .parse()
        .map_err(|_| "--keep must be a number".to_string())?;
    let max_input_chars: usize = take("max-input-chars")?
        .parse()
        .map_err(|_| "--max-input-chars must be a number".to_string())?;
    let now: Timestamp = take("now")?
        .parse()
        .map_err(|_| "--now must be an RFC 3339 timestamp".to_string())?;

    Ok(Args {
        db: PathBuf::from(take("db")?),
        jobs,
        keep,
        max_input_chars,
        now,
    })
}

/// The live database paths this tool refuses to touch.
fn live_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(PathBuf::from(home).join(".local/share/ck/ck.db"));
    }
    if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
        paths.push(PathBuf::from(data).join("ck/ck.db"));
    }

    paths
}

fn refuse_live(db: &Path) -> Result<(), String> {
    let target = db
        .canonicalize()
        .map_err(|error| format!("cannot open {}: {error}", db.display()))?;
    for live in live_paths() {
        if live.canonicalize().is_ok_and(|live| live == target) {
            return Err(format!(
                "{} is the live ck database; measure a scratch copy",
                db.display()
            ));
        }
    }

    Ok(())
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

/// Only the listed jobs can run: they start pending and clean, every other open
/// job is failed with no retry, and no other session gets a new job.
fn prepare_copy(db: &Path, jobs: &[i64]) -> Result<(), String> {
    let conn = Connection::open(db).map_err(|error| error.to_string())?;
    let list = placeholders(jobs.len());
    let run = |sql: &str| {
        conn.execute(sql, params_from_iter(jobs.iter()))
            .map_err(|error| error.to_string())
    };
    run(&format!(
        "UPDATE jobs SET state = 'pending', retry_at = NULL, failures = 0, lease = NULL,
         lease_expires_at = NULL WHERE id IN ({list})"
    ))?;
    run(&format!(
        "UPDATE jobs SET state = 'failed', retry_at = NULL, lease = NULL, lease_expires_at = NULL
         WHERE state <> 'done' AND id NOT IN ({list})"
    ))?;
    run(&format!(
        "UPDATE sessions SET extracted_turns = turn_count
         WHERE seq NOT IN (SELECT session_seq FROM jobs WHERE id IN ({list}))"
    ))?;
    let found: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM jobs WHERE job_type = 'extraction' AND id IN ({list})"),
            params_from_iter(jobs.iter()),
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if found != jobs.len() as i64 {
        return Err(format!(
            "{} of the {} listed jobs are extraction jobs",
            found,
            jobs.len()
        ));
    }

    Ok(())
}

fn placeholder_summary() -> String {
    let sentence = "Placeholder summary for the extract input measurement. ";
    sentence.repeat(SUMMARY_CHARS / sentence.len() + 1)[..SUMMARY_CHARS].to_string()
}

fn settings(keep: usize) -> Result<JobSettings, String> {
    if keep != 0 && !(500..=20_000).contains(&keep) {
        return Err("--keep must be 0 or 500 to 20000, as [jobs] tool_result_keep".to_string());
    }

    let tool_results = match keep {
        0 => ToolResults::Whole,
        keep => ToolResults::Cut(keep),
    };

    Ok(JobSettings {
        settle_minutes: 0,
        tool_results,
        // The measured job ids are a frozen list; a sub-agent job among them
        // must still be measured.
        subagents: true,
        ..JobSettings::default()
    })
}

fn median(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);

    values[values.len() / 2]
}

fn run(args: Args) -> Result<(), String> {
    refuse_live(&args.db)?;
    let settings = settings(args.keep)?;
    prepare_copy(&args.db, &args.jobs)?;
    let mut store = Store::open(&args.db).map_err(|error| error.to_string())?;
    let offers = vec![ProviderOffer {
        name: PROVIDER.to_string(),
        max_input_chars: args.max_input_chars,
    }];
    let listed: BTreeSet<i64> = args.jobs.iter().copied().collect();
    let answer = serde_json::json!({"summary": placeholder_summary(), "findings": []}).to_string();

    let mut tallies: BTreeMap<i64, JobTally> = BTreeMap::new();
    let mut claim_millis = Vec::new();
    let mut other_steps = 0u64;
    loop {
        let started = Instant::now();
        let claimed = store
            .claim_step(PROVIDER, &offers, &settings, args.now)
            .map_err(|error| error.to_string())?;
        claim_millis.push(started.elapsed().as_secs_f64() * 1_000.0);
        let Some(step) = claimed else {
            break;
        };
        if !listed.contains(&step.job) || step.step != "extract" {
            other_steps += 1;
            store
                .fail_step(step.job, &step.lease, "not measured", &settings, args.now)
                .map_err(|error| error.to_string())?;
            continue;
        }
        let chars = (step.system.chars().count() + step.prompt.chars().count()) as u64;
        let tally = tallies.entry(step.job).or_default();
        tally.parts += 1;
        tally.chars += chars;
        if chars > args.max_input_chars as u64 {
            tally.over_budget += 1;
        }
        tally.digest.update(step.system.as_bytes());
        tally.digest.update([0u8]);
        tally.digest.update(step.prompt.as_bytes());
        tally.digest.update([0u8]);
        store
            .submit_step(step.job, &step.lease, &answer, &settings, args.now)
            .map_err(|error| error.to_string())?;
    }

    println!(
        "keep {} max_input_chars {}",
        args.keep, args.max_input_chars
    );
    println!("| job | parts | chars | sha256 |");
    println!("|---|---|---|---|");
    let mut parts = 0u64;
    let mut chars = 0u64;
    let mut over_budget = 0u64;
    for id in &args.jobs {
        let Some(tally) = tallies.remove(id) else {
            println!("| {id} | 0 | 0 | (never claimed) |");
            continue;
        };
        parts += tally.parts;
        chars += tally.chars;
        over_budget += tally.over_budget;
        let digest: String = tally
            .digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        println!("| {id} | {} | {} | {digest} |", tally.parts, tally.chars);
    }
    println!(
        "total: {} jobs, {parts} parts, {chars} chars, {over_budget} prompts over budget",
        args.jobs.len()
    );
    println!("other steps failed unmeasured: {other_steps}");
    println!(
        "median claim time: {:.1} ms over {} claims",
        median(claim_millis.clone()),
        claim_millis.len()
    );

    Ok(())
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    if let Err(error) = run(args) {
        eprintln!("measure_extract_input: {error}");
        std::process::exit(1);
    }
}
