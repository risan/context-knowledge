pub mod collect_commands;
pub mod consolidate_commands;
pub mod edit;
pub mod eval_commands;
pub mod output;
pub mod password;
pub mod portable_commands;
pub mod read_commands;
pub mod server_commands;
pub mod worker_commands;
pub mod write_commands;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::client::{Client, ClientError};
use crate::config;

#[derive(Parser)]
#[command(name = "ck", version, about = "Context Knowledge")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    Serve {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long = "listen")]
        listen: Vec<String>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },
    Owner {
        #[command(subcommand)]
        command: OwnerCommand,
    },
    Status {
        #[arg(long)]
        json: bool,
    },
    Search {
        #[arg(required = true, num_args = 1..)]
        query: Vec<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long = "all-repos")]
        all_repos: bool,
        #[arg(long)]
        history: bool,
        #[arg(long)]
        json: bool,
    },
    Get {
        id: String,
        #[arg(long)]
        version: Option<i64>,
        #[arg(long)]
        json: bool,
    },
    Related {
        id: String,
        #[arg(long)]
        json: bool,
    },
    Add {
        #[arg(long)]
        kind: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        body: String,
        #[arg(long = "alias")]
        alias: Vec<String>,
        #[arg(long)]
        global: bool,
        #[arg(long = "valid-from")]
        valid_from: Option<String>,
        #[arg(long = "valid-until")]
        valid_until: Option<String>,
    },
    Confirm {
        id: String,
        #[arg(long)]
        note: Option<String>,
    },
    Restore {
        id: String,
        version: i64,
    },
    Link {
        id: String,
        #[arg(value_name = "type")]
        link_type: String,
        target: String,
    },
    Flag {
        id: String,
        #[arg(long)]
        note: String,
    },
    Edit {
        id: String,
    },
    Collect {
        #[arg(long)]
        history: bool,
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
    Setup {
        #[arg(long)]
        server: Option<String>,
    },
    Worker {
        #[arg(long)]
        follow: bool,
    },
    Jobs {
        #[command(subcommand)]
        command: JobsCommand,
    },
    Consolidate {
        #[command(subcommand)]
        command: Option<ConsolidateCommand>,
    },
    Export {
        dir: PathBuf,
        #[arg(long)]
        push: bool,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    Import {
        dir: PathBuf,
        #[arg(long)]
        replace: bool,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// File `global` records under the repository their title names (dry run
    /// unless `--apply`).
    Rescope {
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    Model {
        #[command(subcommand)]
        command: ModelCommand,
    },
    Eval {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, default_value = "v2")]
        questions: String,
    },
    Bench {
        #[command(subcommand)]
        command: BenchCommand,
    },
}

#[derive(Subcommand)]
pub enum BenchCommand {
    Prepare {
        #[arg(long)]
        dir: PathBuf,
        #[arg(long)]
        listen: String,
        #[arg(long, default_value_t = 50_000)]
        records: usize,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    Run {
        #[arg(long, default_value_t = 200)]
        searches: usize,
        #[arg(long, default_value_t = 2)]
        step_secs: u64,
        #[arg(long, default_value_t = 10)]
        findings: usize,
    },
}

#[derive(Subcommand)]
pub enum ModelCommand {
    Install {
        #[arg(long)]
        from: Option<PathBuf>,
        #[arg(long)]
        config: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub enum JobsCommand {
    Retry { id: i64 },
}

#[derive(Subcommand)]
pub enum ConsolidateCommand {
    Report {
        run: Option<i64>,
        #[arg(long)]
        json: bool,
    },
    Revert {
        run: i64,
        #[arg(long)]
        change: Option<i64>,
    },
}

#[derive(Subcommand)]
pub enum DeviceCommand {
    Add {
        name: String,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    Revoke {
        name: String,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub enum OwnerCommand {
    SetPassword {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

pub struct Failure {
    pub code: u8,
    pub message: String,
}

impl Failure {
    pub fn error(message: impl Into<String>) -> Failure {
        Failure {
            code: 2,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Failure {
        Failure {
            code: 1,
            message: message.into(),
        }
    }
}

pub fn client_from_env() -> Result<Client, Failure> {
    let config_path = std::env::var_os("CK_CONFIG").map(PathBuf::from);
    let xdg_config_home = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    let ck_server = std::env::var("CK_SERVER").ok();
    let ck_token = std::env::var("CK_TOKEN").ok();

    let config = config::load_client_config(config::ClientConfigInput {
        config_path: config_path.as_deref(),
        xdg_config_home: xdg_config_home.as_deref(),
        home: home.as_deref(),
        ck_server: ck_server.as_deref(),
        ck_token: ck_token.as_deref(),
    })
    .map_err(Failure::error)?;

    Ok(Client::new(config.server, config.token))
}

pub fn client_failure(error: ClientError, server: &str) -> Failure {
    match error {
        ClientError::Unreachable(cause) => Failure::error(cause),
        ClientError::NotFound(message) => Failure::not_found(message),
        ClientError::Conflict { message, .. } => {
            Failure::error(format!("{message} (server {server})"))
        }
        ClientError::Rejected { status, message } => {
            Failure::error(format!("{message} (server {server}, HTTP {status})"))
        }
        ClientError::Preparing(message) => {
            Failure::error(format!("{message} (server {server}, HTTP 503)"))
        }
    }
}

fn with_client<F>(work: F) -> Result<(), Failure>
where
    F: FnOnce(&Client) -> Result<(), Failure>,
{
    let client = client_from_env()?;

    work(&client)
}

// Errors are one line on stderr (D22), even when a TOML parser or the server
// returns a multi-line message.
fn one_line(message: &str) -> String {
    message
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn run() -> ExitCode {
    let cli = Cli::parse();

    let result = match cli.command {
        Command::Serve { config, listen, db } => server_commands::serve(config, listen, db),
        Command::Device { command } => match command {
            DeviceCommand::Add { name, config, db } => {
                server_commands::device_add(&name, config, db)
            }
            DeviceCommand::Revoke { name, config, db } => {
                server_commands::device_revoke(&name, config, db)
            }
        },
        Command::Owner { command } => match command {
            OwnerCommand::SetPassword { config, db } => {
                server_commands::owner_set_password(config, db)
            }
        },
        Command::Status { json } => {
            let local_run = collect_commands::local_run();

            with_client(|client| read_commands::status(client, json, local_run))
        }
        Command::Search {
            query,
            limit,
            all_repos,
            history,
            json,
        } => with_client(|client| {
            read_commands::search(client, query, limit, all_repos, history, json)
        }),
        Command::Get { id, version, json } => {
            with_client(|client| read_commands::get(client, &id, version, json))
        }
        Command::Related { id, json } => {
            with_client(|client| read_commands::related(client, &id, json))
        }
        Command::Add {
            kind,
            title,
            body,
            alias,
            global,
            valid_from,
            valid_until,
        } => with_client(|client| {
            write_commands::add(
                client,
                kind,
                title,
                body,
                alias,
                global,
                valid_from,
                valid_until,
            )
        }),
        Command::Confirm { id, note } => {
            with_client(|client| write_commands::confirm(client, &id, note))
        }
        Command::Restore { id, version } => {
            with_client(|client| write_commands::restore(client, &id, version))
        }
        Command::Link {
            id,
            link_type,
            target,
        } => with_client(|client| write_commands::link(client, &id, &link_type, &target)),
        Command::Flag { id, note } => {
            with_client(|client| write_commands::flag(client, &id, &note))
        }
        Command::Edit { id } => with_client(|client| edit::edit(client, &id)),
        Command::Collect { history, dry_run } => collect_commands::collect(history, dry_run),
        Command::Setup { server } => collect_commands::setup(server),
        Command::Worker { follow } => worker_commands::worker(follow),
        Command::Jobs { command } => match command {
            JobsCommand::Retry { id } => worker_commands::jobs_retry(id),
        },
        Command::Consolidate { command } => match command {
            None => with_client(consolidate_commands::start),
            Some(ConsolidateCommand::Report { run, json }) => {
                with_client(|client| consolidate_commands::report(client, run, json))
            }
            Some(ConsolidateCommand::Revert { run, change }) => {
                with_client(|client| consolidate_commands::revert(client, run, change))
            }
        },
        Command::Export {
            dir,
            push,
            config,
            db,
        } => portable_commands::export(&dir, push, config, db),
        Command::Import {
            dir,
            replace,
            config,
            db,
        } => portable_commands::import(&dir, replace, config, db),
        Command::Rescope { apply, config, db } => server_commands::rescope(apply, config, db),
        Command::Model { command } => match command {
            ModelCommand::Install { from, config } => eval_commands::model_install(from, config),
        },
        Command::Eval { config, questions } => eval_commands::eval(config, &questions),
        Command::Bench { command } => match command {
            BenchCommand::Prepare {
                dir,
                listen,
                records,
                config,
            } => eval_commands::bench_prepare(&dir, &listen, records, config),
            BenchCommand::Run {
                searches,
                step_secs,
                findings,
            } => eval_commands::bench_run(searches, step_secs, findings),
        },
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("ck: {}", one_line(&failure.message));

            ExitCode::from(failure.code)
        }
    }
}
