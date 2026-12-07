pub mod password;
pub mod server_commands;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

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
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("ck: {}", failure.message);

            ExitCode::from(failure.code)
        }
    }
}
