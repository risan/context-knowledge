use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use sha2::{Digest, Sha256};

use crate::ids;
use crate::portable::format;
use crate::store::Store;
use crate::store::StoredRecord;
use crate::store::portable::{ImportCounts, ImportError, RecordHistory};

pub struct ImportOptions {
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Debug)]
pub enum ImportFailure {
    Invalid(Vec<Problem>),
    NotEmpty(i64),
    Failed(String),
}

/// What pass 1 keeps of a parsed file: enough for the cross checks, so memory
/// stays bounded by the file count rather than the export's content (D8).
struct Scanned {
    id: String,
    version: i64,
    created_at: Option<Timestamp>,
    link_targets: Vec<String>,
}

impl Scanned {
    fn of(parsed: format::ParsedFile) -> Scanned {
        Scanned {
            id: parsed.id,
            version: parsed.version,
            created_at: parsed.created_at,
            link_targets: parsed
                .state
                .links
                .into_iter()
                .map(|link| link.target)
                .collect(),
        }
    }
}

struct ScannedFile {
    path: PathBuf,
    parsed: Scanned,
    digest: [u8; 32],
}

#[derive(Debug)]
struct HistoryFile {
    path: PathBuf,
    version: i64,
    digest: [u8; 32],
}

#[derive(Debug)]
struct IndexRecord {
    id: String,
    path: PathBuf,
    version: i64,
    created_at: Timestamp,
    digest: [u8; 32],
    history: Vec<HistoryFile>,
}

#[derive(Debug)]
pub struct Index {
    records: Vec<IndexRecord>,
}

pub fn import(
    db: &Path,
    dir: &Path,
    options: &ImportOptions,
) -> Result<ImportCounts, ImportFailure> {
    let _lock = lock_shared(dir).map_err(ImportFailure::Failed)?;
    let index = scan(dir).map_err(ImportFailure::Invalid)?;
    let mut store = Store::open(db).map_err(|error| {
        ImportFailure::Failed(format!("cannot open database {}: {error}", db.display()))
    })?;

    apply(&mut store, dir, &index, options.replace)
}

fn lock_shared(dir: &Path) -> Result<File, String> {
    let file =
        File::open(dir).map_err(|error| format!("cannot open {}: {error}", dir.display()))?;
    match file.try_lock_shared() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "another ck export or import is using {}",
            dir.display()
        )),
        Err(std::fs::TryLockError::Error(error)) => {
            Err(format!("cannot lock {}: {error}", dir.display()))
        }
    }
}

fn symbolic_link(path: PathBuf) -> Problem {
    Problem {
        path,
        message: "symbolic links are not imported".to_string(),
    }
}

fn sorted_entries(
    dir: &Path,
    relative: &Path,
    problems: &mut Vec<Problem>,
) -> Vec<(String, PathBuf, bool)> {
    let mut items = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            problems.push(Problem {
                path: relative.to_path_buf(),
                message: format!("cannot read the directory: {error}"),
            });
            return items;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                problems.push(Problem {
                    path: relative.to_path_buf(),
                    message: format!("cannot read the directory: {error}"),
                });
                continue;
            }
        };
        let name = match entry.file_name().into_string() {
            Ok(name) => name,
            Err(name) => {
                problems.push(Problem {
                    path: relative.join(&name),
                    message: "the file name is not UTF-8".to_string(),
                });
                continue;
            }
        };
        let path = entry.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                problems.push(Problem {
                    path: relative.join(&name),
                    message: format!("cannot read the entry: {error}"),
                });
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            problems.push(symbolic_link(relative.join(&name)));
            continue;
        }
        items.push((name, path, metadata.file_type().is_dir()));
    }
    items.sort_by(|left, right| left.0.cmp(&right.0));

    items
}

fn read_text(
    path: &Path,
    relative: &Path,
    problems: &mut Vec<Problem>,
) -> Option<(String, [u8; 32])> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            problems.push(Problem {
                path: relative.to_path_buf(),
                message: format!("cannot read the file: {error}"),
            });
            return None;
        }
    };
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    match String::from_utf8(bytes) {
        Ok(text) => Some((text, digest)),
        Err(_) => {
            problems.push(Problem {
                path: relative.to_path_buf(),
                message: "not valid UTF-8".to_string(),
            });
            None
        }
    }
}

/// Returns the first file of each record ID, then every later file that
/// repeats an ID (still link-checked, so every problem is listed).
fn scan_records(dir: &Path, problems: &mut Vec<Problem>) -> (Vec<ScannedFile>, Vec<ScannedFile>) {
    let mut out = Vec::new();
    let mut duplicates = Vec::new();
    let root = dir.join("records");
    let root_relative = PathBuf::from("records");
    match std::fs::symlink_metadata(&root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return (out, duplicates),
        Err(error) => {
            problems.push(Problem {
                path: root_relative,
                message: format!("cannot read the directory: {error}"),
            });
            return (out, duplicates);
        }
        Ok(metadata) if metadata.file_type().is_symlink() => {
            problems.push(symbolic_link(root_relative));
            return (out, duplicates);
        }
        Ok(metadata) if !metadata.file_type().is_dir() => {
            problems.push(Problem {
                path: root_relative,
                message: "records is not a directory".to_string(),
            });
            return (out, duplicates);
        }
        Ok(_) => {}
    }

    let mut first_paths: HashMap<String, PathBuf> = HashMap::new();
    scan_record_directory(
        &root,
        &root_relative,
        true,
        problems,
        &mut first_paths,
        &mut out,
        &mut duplicates,
    );

    (out, duplicates)
}

fn scan_record_directory(
    dir: &Path,
    relative: &Path,
    at_root: bool,
    problems: &mut Vec<Problem>,
    first_paths: &mut HashMap<String, PathBuf>,
    out: &mut Vec<ScannedFile>,
    duplicates: &mut Vec<ScannedFile>,
) {
    let name_attr = ".gitattributes";
    for (name, path, is_dir) in sorted_entries(dir, relative, problems) {
        if is_dir {
            scan_record_directory(
                &path,
                &relative.join(&name),
                false,
                problems,
                first_paths,
                out,
                duplicates,
            );
            continue;
        }
        if at_root && name == name_attr {
            continue;
        }
        let relative = relative.join(&name);
        if !name.ends_with(".md") {
            problems.push(Problem {
                path: relative,
                message: "unexpected file".to_string(),
            });
            continue;
        }
        let Some((text, digest)) = read_text(&path, &relative, problems) else {
            continue;
        };
        let parsed = match format::parse(&text) {
            Ok(parsed) => parsed,
            Err(message) => {
                problems.push(Problem {
                    path: relative,
                    message,
                });
                continue;
            }
        };
        if parsed.created_at.is_none() {
            problems.push(Problem {
                path: relative.clone(),
                message: "missing created_at; record files carry the record's creation time"
                    .to_string(),
            });
            continue;
        }
        match format::id_from_record_file_name(&name) {
            Some(file_id) if file_id == parsed.id => {}
            _ => problems.push(Problem {
                path: relative.clone(),
                message: format!("file name must end with {}.md", parsed.id),
            }),
        }
        if let Some(first) = first_paths.get(&parsed.id) {
            problems.push(Problem {
                path: relative.clone(),
                message: format!("duplicate ID {}; also in {}", parsed.id, first.display()),
            });
            duplicates.push(ScannedFile {
                path: relative,
                parsed: Scanned::of(parsed),
                digest,
            });
            continue;
        }
        first_paths.insert(parsed.id.clone(), relative.clone());
        out.push(ScannedFile {
            path: relative,
            parsed: Scanned::of(parsed),
            digest,
        });
    }
}

fn scan_history(dir: &Path, problems: &mut Vec<Problem>) -> HashMap<String, Vec<ScannedFile>> {
    let mut out = HashMap::new();
    let root = dir.join("history");
    let root_relative = PathBuf::from("history");
    match std::fs::symlink_metadata(&root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return out,
        Err(error) => {
            problems.push(Problem {
                path: root_relative,
                message: format!("cannot read the directory: {error}"),
            });
            return out;
        }
        Ok(metadata) if metadata.file_type().is_symlink() => {
            problems.push(symbolic_link(root_relative));
            return out;
        }
        Ok(metadata) if !metadata.file_type().is_dir() => {
            problems.push(Problem {
                path: root_relative,
                message: "history is not a directory".to_string(),
            });
            return out;
        }
        Ok(_) => {}
    }

    for (name, path, is_dir) in sorted_entries(&root, &root_relative, problems) {
        let relative = root_relative.join(&name);
        if name == ".gitattributes" {
            continue;
        }
        if !is_dir {
            problems.push(Problem {
                path: relative,
                message: "unexpected file".to_string(),
            });
            continue;
        }
        if !ids::is_valid_id(&name) {
            problems.push(Problem {
                path: relative,
                message: "unexpected directory".to_string(),
            });
            continue;
        }
        let mut files = Vec::new();
        for (file_name, file_path, file_is_dir) in sorted_entries(&path, &relative, problems) {
            let file_relative = relative.join(&file_name);
            if file_is_dir {
                problems.push(Problem {
                    path: file_relative,
                    message: "unexpected directory".to_string(),
                });
                continue;
            }
            let Some((text, digest)) = read_text(&file_path, &file_relative, problems) else {
                continue;
            };
            let parsed = match format::parse(&text) {
                Ok(parsed) => parsed,
                Err(message) => {
                    problems.push(Problem {
                        path: file_relative,
                        message,
                    });
                    continue;
                }
            };
            if parsed.created_at.is_some() {
                problems.push(Problem {
                    path: file_relative.clone(),
                    message: "created_at belongs only in the record file".to_string(),
                });
            }
            let expected = format!("{:04}.md", parsed.version);
            if file_name != expected {
                problems.push(Problem {
                    path: file_relative.clone(),
                    message: format!("file name must be {expected}"),
                });
            }
            if parsed.id != name {
                problems.push(Problem {
                    path: file_relative.clone(),
                    message: format!("id {} does not match its directory", parsed.id),
                });
            }
            files.push(ScannedFile {
                path: file_relative,
                parsed: Scanned::of(parsed),
                digest,
            });
        }
        out.insert(name, files);
    }

    out
}

fn check_links(file: &ScannedFile, record_ids: &HashSet<String>, problems: &mut Vec<Problem>) {
    let mut seen = HashSet::new();
    for target in &file.parsed.link_targets {
        if record_ids.contains(target) {
            continue;
        }
        if seen.insert(target.clone()) {
            problems.push(Problem {
                path: file.path.clone(),
                message: format!("link target {target} is not in the import"),
            });
        }
    }
}

fn missing_versions(record: &ScannedFile, versions: &[i64], problems: &mut Vec<Problem>) {
    let total = record.parsed.version - 1;
    let mut next = 1;
    for version in versions {
        if *version > next {
            push_gap(record, next, version - 1, problems);
        }
        if *version >= next {
            next = version + 1;
        }
    }
    if next <= total {
        push_gap(record, next, total, problems);
    }
}

fn push_gap(record: &ScannedFile, first: i64, last: i64, problems: &mut Vec<Problem>) {
    let id = &record.parsed.id;
    let message = if first == last {
        format!("missing earlier version {first} (history/{id}/{first:04}.md)")
    } else {
        format!("missing earlier versions {first} to {last} (history/{id}/)")
    };
    problems.push(Problem {
        path: record.path.clone(),
        message,
    });
}

pub fn scan(dir: &Path) -> Result<Index, Vec<Problem>> {
    let mut problems = Vec::new();

    let marker = PathBuf::from(format::MARKER);
    match std::fs::symlink_metadata(dir.join(&marker)) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            problems.push(Problem {
                path: marker,
                message: "missing ck-export.toml; this is not a ck export".to_string(),
            });
        }
        Err(error) => problems.push(Problem {
            path: marker,
            message: format!("cannot read the marker: {error}"),
        }),
        Ok(metadata) if metadata.file_type().is_symlink() => {
            problems.push(symbolic_link(marker));
        }
        Ok(metadata) if !metadata.file_type().is_file() => {
            problems.push(Problem {
                path: marker,
                message: "ck-export.toml is not a regular file".to_string(),
            });
        }
        Ok(_) => match std::fs::read_to_string(dir.join(&marker)) {
            Ok(text) => {
                if let Err(message) = format::parse_marker(&text) {
                    problems.push(Problem {
                        path: marker,
                        message,
                    });
                }
            }
            Err(error) => problems.push(Problem {
                path: marker,
                message: format!("cannot read the marker: {error}"),
            }),
        },
    }

    let (records, duplicates) = scan_records(dir, &mut problems);
    let mut history = scan_history(dir, &mut problems);
    let record_ids: HashSet<String> = records
        .iter()
        .map(|record| record.parsed.id.clone())
        .collect();

    for record in &records {
        check_links(record, &record_ids, &mut problems);
        let mut files: Vec<&ScannedFile> = history
            .get(&record.parsed.id)
            .map(|files| files.iter().collect())
            .unwrap_or_default();
        files.sort_by_key(|file| file.parsed.version);
        for file in &files {
            check_links(file, &record_ids, &mut problems);
            if file.parsed.version >= record.parsed.version {
                problems.push(Problem {
                    path: file.path.clone(),
                    message: format!(
                        "version {} is not earlier than the current version {}",
                        file.parsed.version, record.parsed.version
                    ),
                });
            }
        }
        let earlier: Vec<i64> = files
            .iter()
            .map(|file| file.parsed.version)
            .filter(|version| *version < record.parsed.version)
            .collect();
        missing_versions(record, &earlier, &mut problems);
    }

    for duplicate in &duplicates {
        check_links(duplicate, &record_ids, &mut problems);
    }

    for (id, files) in &history {
        if record_ids.contains(id) {
            continue;
        }
        for file in files {
            check_links(file, &record_ids, &mut problems);
        }
        problems.push(Problem {
            path: PathBuf::from("history").join(id),
            message: format!("earlier versions of {id} have no record file"),
        });
    }

    problems.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.message.cmp(&right.message))
    });
    if !problems.is_empty() {
        return Err(problems);
    }

    let mut index_records = Vec::new();
    for record in records {
        let Some(created_at) = record.parsed.created_at else {
            continue;
        };
        let mut files: Vec<HistoryFile> = history
            .remove(&record.parsed.id)
            .unwrap_or_default()
            .into_iter()
            .map(|file| HistoryFile {
                path: file.path,
                version: file.parsed.version,
                digest: file.digest,
            })
            .collect();
        files.sort_by_key(|file| file.version);
        index_records.push(IndexRecord {
            id: record.parsed.id,
            path: record.path,
            version: record.parsed.version,
            created_at,
            digest: record.digest,
            history: files,
        });
    }
    index_records.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.id.cmp(&right.id))
    });

    Ok(Index {
        records: index_records,
    })
}

pub fn apply(
    store: &mut Store,
    dir: &Path,
    index: &Index,
    replace: bool,
) -> Result<ImportCounts, ImportFailure> {
    let histories = index.records.iter().map(|record| load_history(dir, record));
    store
        .import_histories(histories, replace)
        .map_err(|error| match error {
            ImportError::NotEmpty(count) => ImportFailure::NotEmpty(count),
            ImportError::Input(message) => ImportFailure::Failed(message),
            ImportError::Store(error) => ImportFailure::Failed(error.to_string()),
        })
}

fn changed(relative: &Path) -> String {
    format!("{} changed during the import", relative.display())
}

fn read_validated(dir: &Path, relative: &Path, digest: &[u8; 32]) -> Result<Vec<u8>, String> {
    let path = dir.join(relative);
    let metadata = std::fs::symlink_metadata(&path).map_err(|_| changed(relative))?;
    if !metadata.file_type().is_file() {
        return Err(changed(relative));
    }
    let bytes = std::fs::read(&path).map_err(|_| changed(relative))?;
    let actual: [u8; 32] = Sha256::digest(&bytes).into();
    if &actual != digest {
        return Err(changed(relative));
    }

    Ok(bytes)
}

fn load_history(dir: &Path, record: &IndexRecord) -> Result<RecordHistory, String> {
    let bytes = read_validated(dir, &record.path, &record.digest)?;
    let text = String::from_utf8(bytes).map_err(|_| changed(&record.path))?;
    let head = format::parse(&text).map_err(|_| changed(&record.path))?;
    let Some(created_at) = head.created_at else {
        return Err(changed(&record.path));
    };
    let mut versions = Vec::with_capacity(record.history.len() + 1);
    for file in &record.history {
        let bytes = read_validated(dir, &file.path, &file.digest)?;
        let text = String::from_utf8(bytes).map_err(|_| changed(&file.path))?;
        let parsed = format::parse(&text).map_err(|_| changed(&file.path))?;
        versions.push(StoredRecord {
            id: record.id.clone(),
            version: file.version,
            current_version: record.version,
            state: parsed.state,
            created_at,
            updated_at: parsed.updated_at,
            change: parsed.change,
        });
    }
    versions.push(StoredRecord {
        id: record.id.clone(),
        version: record.version,
        current_version: record.version,
        state: head.state,
        created_at,
        updated_at: head.updated_at,
        change: head.change,
    });

    Ok(RecordHistory {
        id: record.id.clone(),
        created_at,
        versions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, Change, Link, RecordContent, RecordState, Status};
    use crate::portable::export;

    const T0: &str = "2026-11-01T00:00:00Z";

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn content(title: &str, body: &str) -> RecordContent {
        RecordContent {
            kind: "fact".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            aliases: Vec::new(),
            scope: "global".to_string(),
            valid_from: None,
            valid_until: None,
        }
    }

    fn record_doc(id: &str, version: i64, current: bool, links: Vec<Link>) -> String {
        let state = RecordState {
            content: content("Title", "body"),
            status: Status::Unverified,
            sources: Vec::new(),
            links,
        };
        let record = StoredRecord {
            id: id.to_string(),
            version,
            current_version: version,
            state,
            created_at: at(T0),
            updated_at: at(T0),
            change: Change {
                action: Action::Add,
                device: Some("dev".to_string()),
                restored_from: None,
            },
        };

        format::render(&record, current).unwrap()
    }

    fn export_dir(tmp: &Path) -> PathBuf {
        let dir = tmp.join("export");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format::MARKER), format::MARKER_TEXT).unwrap();

        dir
    }

    fn write_doc(dir: &Path, relative: PathBuf, text: &str) {
        let path = dir.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn problem_pairs(problems: &[Problem]) -> Vec<(String, String)> {
        problems
            .iter()
            .map(|problem| {
                (
                    problem.path.to_string_lossy().to_string(),
                    problem.message.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn scan_lists_every_problem_sorted_by_path() {
        let temp = tempfile::tempdir().unwrap();
        let dir = export_dir(temp.path());
        let id1 = "aaaaaaaaaa";
        let id2 = "bbbbbbbbbb";

        write_doc(
            &dir,
            PathBuf::from(format!("records/global/a-{id1}.md")),
            &record_doc(
                id1,
                3,
                true,
                vec![Link {
                    link_type: "consumes".to_string(),
                    target: "zzzzzzzzzz".to_string(),
                }],
            ),
        );
        write_doc(
            &dir,
            PathBuf::from(format!("history/{id1}/0001.md")),
            &record_doc(id1, 1, false, Vec::new()),
        );
        write_doc(
            &dir,
            PathBuf::from(format!("records/global/copy-{id1}.md")),
            &record_doc(id1, 3, true, Vec::new()),
        );
        write_doc(
            &dir,
            PathBuf::from(format!("history/{id2}/0001.md")),
            &record_doc(id2, 1, true, Vec::new()),
        );
        write_doc(
            &dir,
            PathBuf::from(format!("history/{id2}/0002.md")),
            &record_doc(id2, 1, false, Vec::new()),
        );
        std::fs::write(dir.join("records/global/notes.txt"), b"notes").unwrap();
        std::fs::write(
            dir.join("outside.md"),
            record_doc("cccccccccc", 1, true, Vec::new()),
        )
        .unwrap();
        std::os::unix::fs::symlink(dir.join("outside.md"), dir.join("records/global/link.md"))
            .unwrap();

        let problems = scan(&dir).unwrap_err();

        assert_eq!(
            problem_pairs(&problems),
            vec![
                (
                    format!("history/{id2}"),
                    format!("earlier versions of {id2} have no record file")
                ),
                (
                    format!("history/{id2}/0001.md"),
                    "created_at belongs only in the record file".to_string()
                ),
                (
                    format!("history/{id2}/0002.md"),
                    "file name must be 0001.md".to_string()
                ),
                (
                    format!("records/global/a-{id1}.md"),
                    "link target zzzzzzzzzz is not in the import".to_string()
                ),
                (
                    format!("records/global/a-{id1}.md"),
                    format!("missing earlier version 2 (history/{id1}/0002.md)")
                ),
                (
                    format!("records/global/copy-{id1}.md"),
                    format!("duplicate ID {id1}; also in records/global/a-{id1}.md")
                ),
                (
                    "records/global/link.md".to_string(),
                    "symbolic links are not imported".to_string()
                ),
                (
                    "records/global/notes.txt".to_string(),
                    "unexpected file".to_string()
                ),
            ]
        );
    }

    #[test]
    fn duplicate_record_files_are_link_checked_too() {
        let temp = tempfile::tempdir().unwrap();
        let dir = export_dir(temp.path());
        let id = "aaaaaaaaaa";
        write_doc(
            &dir,
            PathBuf::from(format!("records/global/a-{id}.md")),
            &record_doc(id, 1, true, Vec::new()),
        );
        write_doc(
            &dir,
            PathBuf::from(format!("records/global/b-{id}.md")),
            &record_doc(
                id,
                1,
                true,
                vec![Link {
                    link_type: "consumes".to_string(),
                    target: "zzzzzzzzzz".to_string(),
                }],
            ),
        );

        let problems = scan(&dir).unwrap_err();

        assert_eq!(
            problem_pairs(&problems),
            vec![
                (
                    format!("records/global/b-{id}.md"),
                    format!("duplicate ID {id}; also in records/global/a-{id}.md")
                ),
                (
                    format!("records/global/b-{id}.md"),
                    "link target zzzzzzzzzz is not in the import".to_string()
                ),
            ]
        );
    }

    #[test]
    fn missing_marker_and_unknown_format_are_problems() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("export");
        std::fs::create_dir_all(&dir).unwrap();

        let problems = scan(&dir).unwrap_err();
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].path, PathBuf::from(format::MARKER));
        assert!(problems[0].message.contains("missing ck-export.toml"));

        std::fs::write(dir.join(format::MARKER), b"format = 2\n").unwrap();
        let problems = scan(&dir).unwrap_err();
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].message, "unsupported export format 2");
    }

    #[test]
    fn huge_version_is_one_problem() {
        let temp = tempfile::tempdir().unwrap();
        let dir = export_dir(temp.path());
        let id = "aaaaaaaaaa";
        write_doc(
            &dir,
            format::record_path("global", "Huge", id),
            &record_doc(id, i64::MAX, true, Vec::new()),
        );
        let db = temp.path().join("new.db");

        let problems = scan(&dir).unwrap_err();
        assert_eq!(
            problem_pairs(&problems),
            vec![(
                format!("records/global/huge-{id}.md"),
                format!("missing earlier versions 1 to 9223372036854775806 (history/{id}/)")
            )]
        );

        let failure = import(&db, &dir, &ImportOptions { replace: false }).unwrap_err();
        assert!(matches!(failure, ImportFailure::Invalid(_)), "{failure:?}");
        assert!(!db.exists());
    }

    #[test]
    fn empty_export_imports_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let dir = export_dir(temp.path());
        let db = temp.path().join("empty.db");

        let counts = import(&db, &dir, &ImportOptions { replace: false }).unwrap();

        assert_eq!(counts.records, 0);
        assert_eq!(counts.versions, 0);
        assert!(db.is_file());
    }

    fn valid_export(temp: &Path) -> (Store, String, PathBuf, Index) {
        let mut source = Store::open_in_memory().unwrap();
        let record = source
            .create_record(
                RecordState::new_from_client(content("Title", "one"), "dev", at(T0)),
                &Change {
                    action: Action::Add,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
        let mut state = record.state.clone();
        state.content.body = "two".to_string();
        source
            .write_version(
                &record.id,
                1,
                state,
                &Change {
                    action: Action::Edit,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();
        let dir = temp.join("valid-export");
        export::export(&source, &dir, &export::ExportOptions { push: false }).unwrap();
        let index = scan(&dir).unwrap();

        (source, record.id, dir, index)
    }

    fn target_with_old() -> (Store, String) {
        let mut store = Store::open_in_memory().unwrap();
        let old = store
            .create_record(
                RecordState::new_from_client(content("Old", "old"), "dev", at(T0)),
                &Change {
                    action: Action::Add,
                    device: Some("dev".to_string()),
                    restored_from: None,
                },
            )
            .unwrap();

        (store, old.id)
    }

    #[test]
    fn file_changed_between_passes_rolls_back() {
        let temp = tempfile::tempdir().unwrap();
        let (_source, id, dir, index) = valid_export(temp.path());
        let relative = format::record_path("global", "Title", &id);
        let path = dir.join(&relative);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("two", "three")).unwrap();

        let (mut target, old_id) = target_with_old();
        let failure = apply(&mut target, &dir, &index, true).unwrap_err();

        match failure {
            ImportFailure::Failed(message) => {
                assert!(message.contains("changed during the import"), "{message}");
                assert!(message.contains("records/global/"), "{message}");
            }
            other => panic!("unexpected failure: {other:?}"),
        }
        assert_eq!(target.counts().unwrap().total, 1);
        assert!(target.get_record(&old_id).unwrap().is_some());

        let temp = tempfile::tempdir().unwrap();
        let (_source, id, dir, index) = valid_export(temp.path());
        let relative = format::record_path("global", "Title", &id);
        let path = dir.join(&relative);
        let other = temp.path().join("other.md");
        std::fs::write(&other, record_doc("cccccccccc", 2, true, Vec::new())).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();

        let (mut target, old_id) = target_with_old();
        let failure = apply(&mut target, &dir, &index, true).unwrap_err();

        assert!(matches!(failure, ImportFailure::Failed(_)), "{failure:?}");
        assert_eq!(target.counts().unwrap().total, 1);
        assert!(target.get_record(&old_id).unwrap().is_some());
    }
}
