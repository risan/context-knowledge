use std::path::{Path, PathBuf};

use crate::cli::Failure;
use crate::cli::server_commands;
use crate::portable::export::{self, ExportOptions};
use crate::portable::import::{self, ImportFailure, ImportOptions};

pub fn export(
    dir: &Path,
    push: bool,
    config: Option<PathBuf>,
    db: Option<PathBuf>,
) -> Result<(), Failure> {
    let path = server_commands::db_path(config.as_deref(), db.as_deref())?;
    if !path.is_file() {
        return Err(Failure::error(format!(
            "no database at {}; nothing was exported",
            path.display()
        )));
    }
    let store = server_commands::open_store(&path)?;
    let report = export::export(&store, dir, &ExportOptions { push }).map_err(Failure::error)?;
    println!(
        "exported {} records ({} versions) to {}",
        report.records,
        report.versions,
        dir.display()
    );
    if push {
        match &report.commit {
            Some(commit) => println!("committed {} {}", commit.id, commit.subject),
            None => println!("no change to commit"),
        }
        if let Some(Err(error)) = &report.push {
            return Err(Failure::error(error));
        }
        println!("pushed to origin");
    }

    Ok(())
}

pub fn import(
    dir: &Path,
    replace: bool,
    config: Option<PathBuf>,
    db: Option<PathBuf>,
) -> Result<(), Failure> {
    let path = server_commands::db_path(config.as_deref(), db.as_deref())?;
    let options = ImportOptions { replace };
    match import::import(&path, dir, &options) {
        Ok(counts) => {
            if replace {
                println!(
                    "imported {} records ({} versions) from {}; replaced {} records",
                    counts.records,
                    counts.versions,
                    dir.display(),
                    counts.replaced
                );
            } else {
                println!(
                    "imported {} records ({} versions) from {}",
                    counts.records,
                    counts.versions,
                    dir.display()
                );
            }

            Ok(())
        }
        Err(ImportFailure::Invalid(problems)) => {
            for problem in &problems {
                eprintln!(
                    "ck: {}: {}",
                    super::one_line(&problem.path.display().to_string()),
                    super::one_line(&problem.message)
                );
            }

            Err(Failure::error(format!(
                "import refused: {} problems in {}; nothing was written",
                problems.len(),
                dir.display()
            )))
        }
        Err(ImportFailure::NotEmpty(existing)) => Err(Failure::error(format!(
            "the store at {} already has {} records; ck import --replace replaces them; nothing was written",
            path.display(),
            existing
        ))),
        Err(ImportFailure::Failed(message)) => Err(Failure::error(format!(
            "import failed: {message}; nothing was written"
        ))),
    }
}
