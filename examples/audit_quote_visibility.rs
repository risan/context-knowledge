//! Audits how many stored session quotes a model would still see with tool
//! results trimmed to `K` chars at each end, on a scratch copy of a ck
//! database opened read-only.
//!
//! cargo run --example audit_quote_visibility -- --db <scratch copy> --keep 1000,2000
//!
//! Counting unit: a distinct session-evidence group, `(harness, session,
//! sorted quote texts)`, over every session source of every record version.
//! A group is resolved when each of its quotes appears in some stored turn of
//! that session after whitespace collapsing; unresolved groups (turns purged)
//! are left out of the shares.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ck::config::ToolResults;
use ck::extract::PartTurn;
use ck::extract::output::collapse_whitespace;
use ck::extract::trim;
use ck::model::{Author, Source};
use rusqlite::{Connection, OpenFlags};

const EXAMPLES: usize = 5;

struct Args {
    db: PathBuf,
    keeps: Vec<usize>,
}

/// One session-evidence group and the record version it was first seen on.
struct Group {
    record: String,
    quotes: Vec<String>,
}

/// A resolved group's quotes: per quote, the stored turns that contain it.
struct Resolved {
    record: String,
    quotes: Vec<(String, Vec<usize>)>,
}

fn usage() -> String {
    "usage: audit_quote_visibility --db <scratch copy> --keep <K,K,...>".to_string()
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

    let keeps = take("keep")?
        .split(',')
        .map(|keep| {
            keep.trim()
                .parse::<usize>()
                .map_err(|_| format!("bad keep {keep:?}"))
        })
        .collect::<Result<Vec<_>, _>>()?;

    Ok(Args {
        db: PathBuf::from(take("db")?),
        keeps,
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
                "{} is the live ck database; audit a scratch copy",
                db.display()
            ));
        }
    }

    Ok(())
}

/// Every distinct session-evidence group, keyed by `(harness, session)`.
fn load_groups(conn: &Connection) -> Result<BTreeMap<(String, String), Vec<Group>>, String> {
    let mut statement = conn
        .prepare("SELECT record_id, sources FROM record_versions ORDER BY record_id, version")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| error.to_string())?;

    let mut seen: BTreeSet<(String, String, Vec<String>)> = BTreeSet::new();
    let mut groups: BTreeMap<(String, String), Vec<Group>> = BTreeMap::new();
    for row in rows {
        let (record, sources) = row.map_err(|error| error.to_string())?;
        let sources: Vec<Source> = serde_json::from_str(&sources)
            .map_err(|error| format!("record {record}: bad sources: {error}"))?;
        for source in sources {
            let Source::Session {
                harness,
                session,
                quotes,
                ..
            } = source
            else {
                continue;
            };
            let mut texts: Vec<String> = quotes.into_iter().map(|quote| quote.text).collect();
            texts.sort();
            if !seen.insert((harness.clone(), session.clone(), texts.clone())) {
                continue;
            }
            groups.entry((harness, session)).or_default().push(Group {
                record: record.clone(),
                quotes: texts,
            });
        }
    }

    Ok(groups)
}

fn load_session_turns(
    conn: &Connection,
    harness: &str,
    session: &str,
) -> Result<Vec<PartTurn>, String> {
    let mut statement = conn
        .prepare(
            "SELECT t.seq, t.author, t.at, t.text FROM session_turns t
             JOIN sessions s ON s.seq = t.session_seq
             WHERE s.harness = ?1 AND s.native_id = ?2 ORDER BY t.seq",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([harness, session], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| error.to_string())?;

    let mut turns = Vec::new();
    for row in rows {
        let (turn, author, at, text) = row.map_err(|error| error.to_string())?;
        let author = Author::parse(&author).ok_or_else(|| format!("bad author {author}"))?;
        let at = match at {
            Some(at) => Some(at.parse().map_err(|_| format!("bad turn time {at}"))?),
            None => None,
        };
        turns.push(PartTurn {
            turn,
            author,
            at,
            text,
            shown: None,
        });
    }

    Ok(turns)
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    refuse_live(&args.db)?;
    let conn = Connection::open_with_flags(&args.db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| error.to_string())?;

    let groups = load_groups(&conn)?;
    let total: usize = groups.values().map(Vec::len).sum();
    let mut unresolved = 0usize;
    let mut quoting_results = 0usize;
    let mut losing_any: BTreeMap<usize, usize> = BTreeMap::new();
    let mut losing_every: BTreeMap<usize, usize> = BTreeMap::new();
    let mut examples: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut resolved_count = 0usize;

    for ((harness, session), session_groups) in &groups {
        let turns = load_session_turns(&conn, harness, session)?;
        let collapsed: Vec<String> = turns
            .iter()
            .map(|turn| collapse_whitespace(&turn.text))
            .collect();
        let mut resolved = Vec::new();
        for group in session_groups {
            let quotes: Vec<(String, Vec<usize>)> = group
                .quotes
                .iter()
                .map(|quote| {
                    let quote = collapse_whitespace(quote);
                    let found = collapsed
                        .iter()
                        .enumerate()
                        .filter(|(_, text)| text.contains(&quote))
                        .map(|(index, _)| index)
                        .collect();

                    (quote, found)
                })
                .collect();
            if quotes
                .iter()
                .any(|(_, found): &(String, Vec<usize>)| found.is_empty())
            {
                unresolved += 1;
                continue;
            }
            resolved.push(Resolved {
                record: group.record.clone(),
                quotes,
            });
        }
        if resolved.is_empty() {
            continue;
        }
        resolved_count += resolved.len();

        let mut is_result = Vec::new();
        let mut previous: Option<(&PartTurn, bool)> = None;
        for turn in &turns {
            let call = trim::class_after(previous, turn);
            is_result.push(turn.author == Author::Tool && !call);
            previous = Some((turn, call));
        }
        for group in &resolved {
            let quotes_result = group
                .quotes
                .iter()
                .any(|(_, found)| found.iter().any(|index| is_result[*index]));
            if quotes_result {
                quoting_results += 1;
            }
        }

        for keep in &args.keeps {
            let mut shown = turns.clone();
            trim::mark_shown(&mut shown, None, ToolResults::Cut(*keep));
            let visible: Vec<String> = shown
                .iter()
                .map(|turn| collapse_whitespace(turn.shown.as_deref().unwrap_or(&turn.text)))
                .collect();
            for group in &resolved {
                let mut lost = 0;
                for (quote, found) in &group.quotes {
                    if visible.iter().any(|text| text.contains(quote.as_str())) {
                        continue;
                    }
                    lost += 1;
                    let list = examples.entry(*keep).or_default();
                    if list.len() < EXAMPLES {
                        let turn = turns[found[0]].turn;
                        let start: String = quote.chars().take(80).collect();
                        list.push(format!("{} turn {turn}: {start}", group.record));
                    }
                }
                if lost > 0 {
                    *losing_any.entry(*keep).or_default() += 1;
                }
                if lost == group.quotes.len() {
                    *losing_every.entry(*keep).or_default() += 1;
                }
            }
        }
    }

    let share = |count: usize| {
        if resolved_count == 0 {
            0.0
        } else {
            100.0 * count as f64 / resolved_count as f64
        }
    };
    println!("groups: {total}");
    println!(
        "resolved: {resolved_count} ({:.1}% coverage)",
        if total == 0 {
            0.0
        } else {
            100.0 * resolved_count as f64 / total as f64
        }
    );
    println!("unresolved (turns gone): {unresolved}");
    println!(
        "resolved groups quoting tool-result turns: {quoting_results} ({:.1}%)",
        share(quoting_results)
    );
    for keep in &args.keeps {
        let any = losing_any.get(keep).copied().unwrap_or(0);
        let every = losing_every.get(keep).copied().unwrap_or(0);
        println!(
            "keep {keep}: {any} groups lose any quote ({:.2}%), {every} lose every quote ({:.2}%)",
            share(any),
            share(every)
        );
        for example in examples.get(keep).into_iter().flatten() {
            println!("  {example}");
        }
    }

    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("audit_quote_visibility: {error}");
        std::process::exit(2);
    }
}
