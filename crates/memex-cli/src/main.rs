//! `memex` — a self-hosted shared brain for humans and their AIs.

mod serve;

// Modules of the library, re-exported at the crate root so that `serve.rs`
// can use them as `crate::config`, `crate::tunnel`, `crate::update`, …
#[allow(unused_imports)]
pub(crate) use memex_cli::{backup, config, model, setup, status, system, tunnel, ui, update, util};

use anyhow::Result;
use clap::{Parser, Subcommand};
use config::Config;
use memex_cli::commands::{self, Context};
use memex_cli::setup::wizard::{self, Canceled};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "memex", version, about = "A self-hosted shared brain for humans and their AIs")]
struct Cli {
    /// Path to the configuration file.
    #[arg(long, global = true, env = "MEMEX_CONFIG", default_value = config::DEFAULT_CONFIG_PATH)]
    config: PathBuf,
    /// Language of the messages (en, fr), remembered for the next runs.
    /// Default: the last choice, else the environment.
    #[arg(long, global = true)]
    lang: Option<String>,
    /// Line-by-line questions instead of the full-screen interface.
    #[arg(long, global = true)]
    plain: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server.
    Serve,
    /// Interactive assistant: every command below, from menus.
    Setup,
    /// Install Memex on this machine (asks questions unless --mode is given).
    Install(commands::InstallArgs),
    /// Check for a new version and install it.
    Update(commands::UpdateArgs),
    /// Show the state of this instance.
    Status,
    /// Write a backup archive (works while the server runs).
    Backup(commands::BackupArgs),
    /// Replace the data with the content of a backup archive.
    Restore(commands::RestoreArgs),
    /// Create a password-reset link for an administrator, or erase everything.
    Reset(commands::ResetArgs),
    /// Remove Memex from this machine (keeps the data unless --purge).
    Uninstall(commands::UninstallArgs),
    /// Rebuild the search indexes and record files changed on disk.
    Reindex,
    /// Manage the embedding model of semantic search.
    Model {
        #[command(subcommand)]
        command: memex_cli::model::ModelCommand,
    },
    /// Show or change the settings of this instance.
    Config {
        #[command(subcommand)]
        command: memex_cli::settings::ConfigCommand,
    },
    /// Manage the notification channels (e-mail, Telegram, SMS, webhooks).
    Notify {
        #[command(subcommand)]
        command: memex_cli::notify::NotifyCommand,
    },
    /// Print a fresh setup key (only while no account exists).
    AdminKey,
    /// Print the version.
    Version,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let (ui, language_known) = ui::Ui::resolve(cli.lang.as_deref(), &cli.config);
    match run(cli, ui, language_known) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.is::<Canceled>() => ExitCode::from(130),
        Err(e) => {
            eprintln!("{} {e:#}", ui.t("cli-error"));
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli, ui: ui::Ui, language_known: bool) -> Result<()> {
    if cli.plain {
        memex_cli::front::force_plain();
    }
    let command = match cli.command {
        Some(command) => command,
        // `memex` alone opens the assistant when someone is at the terminal.
        None if wizard::interactive() => Command::Setup,
        None => {
            use clap::CommandFactory;
            Cli::command().print_help()?;
            return Ok(());
        }
    };
    // The commands that write to the data directory keep what they create
    // to the account running them. The others install or replace programs
    // and system files, which other accounts must be able to read: they
    // keep the umask they were given.
    let installs = matches!(
        command,
        Command::Setup | Command::Install(_) | Command::Update(_) | Command::Uninstall(_) | Command::Version
    );
    if !installs {
        memex_cli::util::private_umask();
    }
    if let Command::Serve = command {
        let config = if cli.config.exists() { Config::load(&cli.config)? } else { Config::default() };
        config::set_active_path(&cli.config);
        init_logging();
        return tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?
            .block_on(serve::run(config));
    }
    let ask_language = !language_known;
    let mut ctx = Context::new(ui, cli.config)?;
    match command {
        Command::Serve => Ok(()),
        Command::Setup => commands::setup(&mut ctx, ask_language),
        Command::Install(args) => commands::install(&ctx, &args),
        Command::Update(args) => commands::update(&ctx, &args),
        Command::Status => commands::status(&ctx),
        Command::Backup(args) => commands::backup(&ctx, &args),
        Command::Restore(args) => commands::restore(&ctx, &args),
        Command::Reset(args) => commands::reset(&ctx, &args),
        Command::Uninstall(args) => commands::uninstall(&ctx, &args),
        Command::Reindex => commands::reindex(&ctx),
        Command::Model { command } => commands::model(&ctx, &command),
        Command::Config { command } => memex_cli::settings::command(&ctx, &command),
        Command::Notify { command } => memex_cli::notify::command(&ctx, &command),
        Command::AdminKey => commands::admin_key(&ctx),
        Command::Version => {
            println!("memex {}", memex_cli::VERSION);
            Ok(())
        }
    }
}

/// What is logged: `MEMEX_LOG` when set, `info` otherwise.
///
/// The MCP library logs three lines at `info` for every request it serves
/// (one tool call of an AI client is one request), which says nothing a
/// person reads and grows the log with the traffic. It is held to
/// warnings unless the filter names it: `MEMEX_LOG=info,rmcp=info` brings
/// the lines back.
fn log_filter(configured: Option<&str>) -> String {
    let spec = configured.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("info");
    if spec.contains("rmcp") {
        spec.to_string()
    } else {
        format!("{spec},rmcp=warn")
    }
}

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let configured = std::env::var("MEMEX_LOG").ok();
    let filter = EnvFilter::try_new(log_filter(configured.as_deref()))
        .unwrap_or_else(|_| EnvFilter::new(log_filter(None)));
    tracing_subscriber::fmt().with_env_filter(filter).with_target(false).init();
}

#[cfg(test)]
mod tests {
    use super::log_filter;
    use tracing_subscriber::EnvFilter;

    #[test]
    fn the_mcp_library_is_quiet_unless_asked() {
        assert_eq!(log_filter(None), "info,rmcp=warn");
        assert_eq!(log_filter(Some("")), "info,rmcp=warn");
        assert_eq!(log_filter(Some("debug")), "debug,rmcp=warn");
        assert_eq!(log_filter(Some("warn,memex_sync=debug")), "warn,memex_sync=debug,rmcp=warn");
        // Naming the library is asking.
        assert_eq!(log_filter(Some("info,rmcp=info")), "info,rmcp=info");
        assert_eq!(log_filter(Some("rmcp=trace")), "rmcp=trace");
        for spec in [None, Some("debug"), Some("info,rmcp=debug")] {
            assert!(EnvFilter::try_new(log_filter(spec)).is_ok());
        }
    }
}
