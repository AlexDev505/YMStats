use anyhow::Result;
use clap::{Parser, Subcommand};

mod daemon;

#[derive(Parser)]
#[command(
    name = "ym-stats-daemon",
    version,
    about = "Фоновый сборщик YM Stats",
    args_conflicts_with_subcommands = true
)]
struct Args {
    #[command(flatten)]
    schedule: daemon::DaemonArgs,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Настроить запуск сборщика при входе пользователя в систему.
    Autostart {
        #[command(subcommand)]
        action: daemon::Autostart,
    },
}

async fn run(args: Args) -> Result<()> {
    match args.command {
        Some(Command::Autostart { action }) => daemon::autostart(action),
        None => daemon::run(args.schedule).await,
    }
}

#[tokio::main]
async fn main() {
    if let Err(error) = run(Args::parse()).await {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}
