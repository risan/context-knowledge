use std::path::{Path, PathBuf};

use crate::cli::Failure;
use crate::config::{self, EmbeddingModel};
use crate::embedding::install::{HF_BASE, STATIC_MULTILINGUAL_FILES, download, install_from_dir};

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn embedding_config(config_flag: Option<&Path>) -> Result<config::EmbeddingConfig, Failure> {
    let xdg_config_home = env("XDG_CONFIG_HOME");
    let home = env("HOME");
    let xdg_data_home = env("XDG_DATA_HOME");

    config::load_embedding_config(
        config_flag,
        xdg_config_home.as_deref(),
        home.as_deref(),
        xdg_data_home.as_deref(),
    )
    .map_err(Failure::error)
}

pub fn model_install(from: Option<PathBuf>, config_flag: Option<PathBuf>) -> Result<(), Failure> {
    let config = embedding_config(config_flag.as_deref())?;
    let name = config.model.name();
    if !matches!(config.model, EmbeddingModel::StaticMultilingual) {
        return Err(Failure::error(format!(
            "nothing to install for embedding model {name}"
        )));
    }

    let mut report = |line: String| eprintln!("{line}");
    let result = match from {
        Some(source) => install_from_dir(
            &source,
            &config.dir,
            &STATIC_MULTILINGUAL_FILES,
            &mut report,
        ),
        None => download(
            HF_BASE,
            &config.dir,
            &STATIC_MULTILINGUAL_FILES,
            &mut report,
        ),
    };
    result.map_err(Failure::error)?;

    println!(
        "installed {name} in {}; restart ck serve to load it",
        config.dir.display()
    );

    Ok(())
}
