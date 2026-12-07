use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::portable::format;
use crate::portable::git;
use crate::store::Store;

pub struct ExportOptions {
    pub push: bool,
}

pub struct ExportReport {
    pub records: usize,
    pub versions: usize,
    pub commit: Option<git::Commit>,
    pub push: Option<Result<(), String>>,
}

pub fn export(store: &Store, dir: &Path, options: &ExportOptions) -> Result<ExportReport, String> {
    if options.push {
        git::check_push_target(dir)?;
    } else {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    }
    let _lock = lock_directory(dir)?;
    check_marker(dir)?;
    remove_symlinks(&dir.join("records"))?;
    remove_symlinks(&dir.join("history"))?;

    let mut written = HashSet::new();
    let mut titles = BTreeMap::new();
    let mut records = 0;
    let mut versions = 0;
    {
        let snapshot = store.read_snapshot().map_err(|error| error.to_string())?;
        let ids = store.record_ids().map_err(|error| error.to_string())?;
        for id in ids {
            let Some(history) = store
                .record_history(&id)
                .map_err(|error| error.to_string())?
            else {
                continue;
            };
            let Some(head) = history.versions.last() else {
                return Err(format!("record {id} has no versions"));
            };
            for version in &history.versions[..history.versions.len() - 1] {
                let path = format::history_path(&id, version.version);
                let text = format::render(version, false)?;
                write_if_changed(dir, &path, text.as_bytes())?;
                written.insert(path);
            }
            let path =
                format::record_path(&head.state.content.scope, &head.state.content.title, &id);
            let text = format::render(head, true)?;
            write_if_changed(dir, &path, text.as_bytes())?;
            written.insert(path);
            titles.insert(id.clone(), head.state.content.title.clone());
            records += 1;
            versions += history.versions.len();
        }
        drop(snapshot);
    }

    let marker = PathBuf::from(format::MARKER);
    write_if_changed(dir, &marker, format::MARKER_TEXT.as_bytes())?;
    written.insert(marker);
    for root in ["records", "history"] {
        let path = Path::new(root).join(".gitattributes");
        write_if_changed(dir, &path, format::GIT_ATTRIBUTES.as_bytes())?;
        written.insert(path);
    }

    sweep(dir, "records", &written)?;
    sweep(dir, "history", &written)?;

    let (commit, push) = if options.push {
        let commit = git::commit_all(dir, &titles)?;
        let push = Some(git::push(dir));

        (commit, push)
    } else {
        (None, None)
    };

    Ok(ExportReport {
        records,
        versions,
        commit,
        push,
    })
}

fn lock_directory(dir: &Path) -> Result<File, String> {
    let file =
        File::open(dir).map_err(|error| format!("cannot open {}: {error}", dir.display()))?;
    match file.try_lock() {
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

fn check_marker(dir: &Path) -> Result<(), String> {
    let marker = dir.join(format::MARKER);
    match std::fs::symlink_metadata(&marker) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() {
                return Err(invalid_marker(&marker));
            }
            let text = std::fs::read_to_string(&marker)
                .map_err(|error| format!("cannot read {}: {error}", marker.display()))?;
            format::parse_marker(&text).map_err(|_| invalid_marker(&marker))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let has_records = std::fs::symlink_metadata(dir.join("records")).is_ok();
            let has_history = std::fs::symlink_metadata(dir.join("history")).is_ok();
            if has_records || has_history {
                Err(format!(
                    "{} has records/ or history/ but no ck-export.toml; ck export writes only into an empty directory or an earlier export",
                    dir.display()
                ))
            } else {
                Ok(())
            }
        }
        Err(error) => Err(format!("cannot read {}: {error}", marker.display())),
    }
}

fn invalid_marker(marker: &Path) -> String {
    format!(
        "{} is not a valid ck export marker; nothing was changed",
        marker.display()
    )
}

fn remove_symlinks(root: &Path) -> Result<(), String> {
    // A symlinked root would make read_dir and the writes follow it out of <dir>.
    match std::fs::symlink_metadata(root) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return std::fs::remove_file(root)
                .map_err(|error| format!("cannot remove {}: {error}", root.display()));
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("cannot read {}: {error}", root.display())),
    }

    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("cannot read {}: {error}", root.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot read {}: {error}", root.display()))?;
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if metadata.file_type().is_symlink() {
            std::fs::remove_file(&path)
                .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
        } else if metadata.file_type().is_dir() {
            remove_symlinks(&path)?;
        }
    }

    Ok(())
}

fn write_if_changed(root: &Path, relative: &Path, bytes: &[u8]) -> Result<(), String> {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    match std::fs::read(&path) {
        Ok(existing) if existing == bytes => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    }
    std::fs::write(&path, bytes)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

fn sweep(base: &Path, root_relative: &str, written: &HashSet<PathBuf>) -> Result<(), String> {
    let root = base.join(root_relative);
    let Ok(metadata) = std::fs::symlink_metadata(&root) else {
        return Ok(());
    };
    if !metadata.file_type().is_dir() {
        return Ok(());
    }
    let mut directories = Vec::new();
    prune(base, &root, written, &mut directories)?;
    directories.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
    for dir in directories {
        match std::fs::remove_dir(&dir) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
                ) => {}
            Err(error) => {
                return Err(format!("cannot remove {}: {error}", dir.display()));
            }
        }
    }

    Ok(())
}

fn prune(
    base: &Path,
    current: &Path,
    written: &HashSet<PathBuf>,
    directories: &mut Vec<PathBuf>,
) -> Result<(), String> {
    directories.push(current.to_path_buf());
    let entries = std::fs::read_dir(current)
        .map_err(|error| format!("cannot read {}: {error}", current.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot read {}: {error}", current.display()))?;
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if metadata.file_type().is_dir() {
            prune(base, &path, written, directories)?;
        } else if metadata.file_type().is_symlink() {
            std::fs::remove_file(&path)
                .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
        } else {
            let relative = path
                .strip_prefix(base)
                .map_err(|error| format!("cannot place {}: {error}", path.display()))?
                .to_path_buf();
            if !written.contains(&relative) {
                std::fs::remove_file(&path)
                    .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
            }
        }
    }

    Ok(())
}
