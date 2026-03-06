use clap::Args;
use clap::Parser;
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "codac",
    version,
    about = "Manage multiple ChatGPT accounts for Codex"
)]
pub struct Cli {
    /// Path to the shared Codex home. Defaults to the same resolution Codex uses.
    #[arg(long)]
    pub codex_home: Option<PathBuf>,

    /// Codex binary to invoke for staged login and wrapped runs.
    #[arg(long, default_value = "codex")]
    pub codex_bin: String,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Login to a new ChatGPT account via a staged Codex login flow.
    Login(LoginArgs),
    /// Import the current shared Codex auth into the archive store.
    ImportCurrent(ImportCurrentArgs),
    /// Show archived accounts.
    List,
    /// Show the current active shared Codex account.
    Current,
    /// Make an archived account the active shared Codex account for future runs.
    Use(UseArgs),
    /// Launch Codex under a selected archived account and sync refreshed tokens back afterward.
    Run(RunArgs),
    /// Remove an archived account.
    Remove(RemoveArgs),
}

#[derive(Debug, Args)]
pub struct LoginArgs {
    pub alias: String,

    #[arg(long)]
    pub device_auth: bool,

    #[arg(long)]
    pub activate: bool,
}

#[derive(Debug, Args)]
pub struct ImportCurrentArgs {
    pub alias: String,
}

#[derive(Debug, Args)]
pub struct UseArgs {
    pub alias: String,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    pub alias: String,

    #[arg(trailing_var_arg = true)]
    pub codex_args: Vec<String>,
}

#[derive(Debug, Args)]
pub struct RemoveArgs {
    pub alias: String,
}
