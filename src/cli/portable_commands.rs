use std::path::{Path, PathBuf};

use crate::cli::Failure;
use crate::cli::server_commands;
use crate::portable::export;

pub fn export(dir: &Path, config: Option<PathBuf>, db: Option<PathBuf>) -> Result<(), Failure> {
    let path = server_commands::db_path(config.as_deref(), db.as_deref())?;
    if !path.is_file() {
        return Err(Failure::error(format!(
            "no database at {}; nothing was exported",
            path.display()
        )));
    }
    let store = server_commands::open_store(&path)?;
    let report = export::export(&store, dir).map_err(Failure::error)?;
    println!(
        "exported {} records ({} versions) to {}",
        report.records,
        report.versions,
        dir.display()
    );

    Ok(())
}
