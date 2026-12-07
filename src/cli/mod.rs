use clap::Parser;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "ck", version, about = "Context Knowledge")]
pub struct Cli {}

pub fn run() -> ExitCode {
    let _cli = Cli::parse();
    ExitCode::SUCCESS
}
