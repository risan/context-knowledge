use std::path::{Path, PathBuf};

use crate::cli::Failure;
use crate::cli::password::prompt_password;
use crate::store::{Store, StoreError};
use crate::{config, owner, server};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

pub(crate) fn db_path(
    config_flag: Option<&Path>,
    db_flag: Option<&Path>,
) -> Result<PathBuf, Failure> {
    let xdg_config_home = env("XDG_CONFIG_HOME");
    let home = env("HOME");
    let xdg_data_home = env("XDG_DATA_HOME");

    config::resolve_db_path(
        db_flag,
        config_flag,
        xdg_config_home.as_deref(),
        home.as_deref(),
        xdg_data_home.as_deref(),
    )
    .map_err(Failure::error)
}

pub(crate) fn open_store(path: &Path) -> Result<Store, Failure> {
    Store::open(path).map_err(|error| {
        Failure::error(format!("cannot open database {}: {error}", path.display()))
    })
}

fn store_failure(error: StoreError) -> Failure {
    Failure::error(error.to_string())
}

pub fn serve(
    config_flag: Option<PathBuf>,
    listen: Vec<String>,
    db_flag: Option<PathBuf>,
) -> Result<(), Failure> {
    let xdg_config_home = env("XDG_CONFIG_HOME");
    let home = env("HOME");
    let xdg_data_home = env("XDG_DATA_HOME");

    let config = config::load_server_config(config::ServerConfigInput {
        config_path: config_flag.as_deref(),
        listen,
        db: db_flag.as_deref(),
        xdg_config_home: xdg_config_home.as_deref(),
        home: home.as_deref(),
        xdg_data_home: xdg_data_home.as_deref(),
    })
    .map_err(Failure::error)?;

    server::serve(config).map_err(Failure::error)
}

/// Lists, or with `apply` files, the `global` records whose title names one
/// repository their sessions touched.
pub fn rescope(
    apply: bool,
    config_flag: Option<PathBuf>,
    db_flag: Option<PathBuf>,
) -> Result<(), Failure> {
    let path = db_path(config_flag.as_deref(), db_flag.as_deref())?;
    if !path.is_file() {
        return Err(Failure::error(format!("no database at {}", path.display())));
    }
    let mut store = open_store(&path)?;
    let found = store.rescope_candidates().map_err(store_failure)?;
    for candidate in &found {
        println!(
            "{} -> {}  {}",
            candidate.id, candidate.target, candidate.title
        );
    }
    if !apply {
        println!(
            "{} global records name one repository; run with --apply to file them there",
            found.len()
        );

        return Ok(());
    }
    let moved = store.apply_rescopes(&found).map_err(store_failure)?;
    println!("filed {moved} records under their repository");

    Ok(())
}

pub fn device_add(
    name: &str,
    config_flag: Option<PathBuf>,
    db_flag: Option<PathBuf>,
) -> Result<(), Failure> {
    let path = db_path(config_flag.as_deref(), db_flag.as_deref())?;
    let mut store = open_store(&path)?;

    let token = store.add_device(name).map_err(store_failure)?;
    println!("{token}");
    eprintln!(
        "device {name} added; the token is shown once; set it as token in ~/.config/ck/config.toml or CK_TOKEN on that device"
    );

    Ok(())
}

pub fn device_revoke(
    name: &str,
    config_flag: Option<PathBuf>,
    db_flag: Option<PathBuf>,
) -> Result<(), Failure> {
    let path = db_path(config_flag.as_deref(), db_flag.as_deref())?;
    let mut store = open_store(&path)?;

    match store.revoke_device(name).map_err(store_failure)? {
        true => {
            println!("device {name} revoked");

            Ok(())
        }
        false => Err(Failure::not_found(format!("no device {name}"))),
    }
}

pub fn owner_set_password(
    config_flag: Option<PathBuf>,
    db_flag: Option<PathBuf>,
) -> Result<(), Failure> {
    let path = db_path(config_flag.as_deref(), db_flag.as_deref())?;
    let first = prompt_password("new owner password: ").map_err(terminal_failure)?;
    let second = prompt_password("repeat owner password: ").map_err(terminal_failure)?;
    if first != second {
        return Err(Failure::error(
            "owner passwords do not match; nothing changed",
        ));
    }
    owner::check_new_password(&first)
        .map_err(|error| Failure::error(format!("{error}; nothing changed")))?;

    let hash = owner::hash_password(&first).map_err(Failure::error)?;
    let mut store = open_store(&path)?;
    store
        .set_owner_password_hash(&hash)
        .map_err(store_failure)?;
    println!("owner password set");

    Ok(())
}

fn terminal_failure(message: String) -> Failure {
    Failure::error(format!(
        "owner set-password needs the owner password typed at a terminal, and {message}; nothing changed"
    ))
}
