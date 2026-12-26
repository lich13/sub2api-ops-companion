use clap::{Parser, Subcommand};

mod demo;
mod load;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Parser)]
#[command(about = "Local synthetic QA and reproducible load checks")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start the loopback-only, synthetic demo ledger.
    Demo(demo::Options),
    /// Run a deterministic synthetic HTTP benchmark or mixed load.
    Load(load::Options),
}

#[tokio::main]
async fn main() {
    let result = match Args::parse().command {
        Command::Demo(options) => demo::run(options).await,
        Command::Load(options) => load::run(options).await,
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
