use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::cli::Failure;
use crate::config::{self, EmbeddingModel};
use crate::embedding::Embedder;
use crate::embedding::e5::E5_SMALL;
use crate::embedding::install::{E5_SMALL_FILES, HF_BASE, download, install_from_dir, installed};
use crate::embedding::test_hash::TestHash;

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
    if !matches!(config.model, EmbeddingModel::E5Small) {
        return Err(Failure::error(format!(
            "nothing to install for embedding model {name}"
        )));
    }

    let mut report = |line: String| eprintln!("{line}");
    let result = match from {
        Some(source) => install_from_dir(&source, &config.dir, &E5_SMALL_FILES, &mut report),
        None => download(HF_BASE, &config.dir, &E5_SMALL_FILES, &mut report),
    };
    result.map_err(Failure::error)?;

    println!(
        "installed {name} in {}; restart ck serve to load it",
        config.dir.display()
    );

    Ok(())
}

pub fn eval(config_flag: Option<PathBuf>, questions: &str) -> Result<(), Failure> {
    let questions = match questions {
        "v1" => crate::eval::questions(),
        "v2" => crate::eval::questions_v2(),
        _ => return Err(Failure::error("--questions must be v1 or v2")),
    }
    .map_err(Failure::error)?;
    let config = embedding_config(config_flag.as_deref())?;
    let name = config.model.name();
    let embedder: Arc<dyn Embedder> = match &config.model {
        EmbeddingModel::None => {
            return Err(Failure::error(
                "ck eval needs an embedding model; the server config turns embeddings off",
            ));
        }
        EmbeddingModel::TestHash { concepts } => Arc::new(TestHash::new(concepts)),
        EmbeddingModel::E5Small => {
            if !installed(&config.dir, &E5_SMALL_FILES) {
                return Err(Failure::error(format!(
                    "embedding model {name} is not installed in {}; run ck model install",
                    config.dir.display()
                )));
            }
            Arc::new(crate::embedding::e5::load(&config.dir, &E5_SMALL).map_err(Failure::error)?)
        }
    };

    let report = crate::eval::run(embedder, questions).map_err(Failure::error)?;
    print!("{}", crate::eval::render(&report));
    if report.passed() {
        return Ok(());
    }

    Err(Failure {
        code: 1,
        message: "the eval gate failed".to_string(),
    })
}

pub fn bench_prepare(
    dir: &Path,
    listen: &str,
    records: usize,
    config_flag: Option<PathBuf>,
) -> Result<(), Failure> {
    let config = embedding_config(config_flag.as_deref())?;
    crate::bench::prepare(dir, listen, records, &config, &mut |line| {
        println!("{line}")
    })
    .map_err(Failure::error)?;

    Ok(())
}

pub fn bench_run(searches: usize, step_secs: u64, findings: usize) -> Result<(), Failure> {
    if findings > 50 {
        return Err(Failure::error("--findings must be 0 to 50"));
    }
    let client = crate::cli::client_from_env()?;
    let report = crate::bench::run(
        &client,
        searches,
        std::time::Duration::from_secs(step_secs),
        findings,
        &mut |line| println!("{line}"),
    )
    .map_err(Failure::error)?;
    print!("{}", crate::bench::render(&report));
    if crate::bench::target_met(&report) && crate::bench::r8_shortfalls(&report).is_empty() {
        return Ok(());
    }

    Err(Failure {
        code: 1,
        message: "the R8 target was not met".to_string(),
    })
}
