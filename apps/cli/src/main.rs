//! Unified SeaVoice CLI (`seavoice serve`, `seavoice mcp`, `seavoice history`, `seavoice search`, `seavoice models`).

use clap::{Parser, Subcommand};
use engine_daemon::{run_mcp_stdio, serve, DaemonState};
use engine_local_models::LocalModelStore;
use engine_storage::{render_markdown, render_srt, SeaVoiceStore};
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "seavoice", version, about = "SeaVoice — Local & Cloud Live Translation, Dictation, Meetings, OCR, Dubbing & Lip-Sync")]
struct Cli {
    /// Custom SeaVoice data directory
    #[arg(long)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the local Engine Daemon (OBS Browser Source SSE + REST API + LAN Companion)
    Serve {
        #[arg(long, default_value = "127.0.0.1:8787")]
        addr: SocketAddr,
        #[arg(long)]
        allow_lan: bool,
    },
    /// Start the read-only Model Context Protocol (MCP) server over stdio
    Mcp,
    /// List recorded sessions or export one as SRT / Markdown
    History {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        session: Option<i64>,
        #[arg(long, default_value = "md")]
        format: String,
    },
    /// BM25 full-text search across original & translated transcripts
    Search {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// List installed local models across all 6 categories
    Models,
}

fn resolve_data_dir(custom: Option<PathBuf>) -> PathBuf {
    custom.unwrap_or_else(|| {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("SeaVoice")
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let data_dir = resolve_data_dir(cli.data_dir);
    let db_path = data_dir.join("seavoice.db");

    match cli.command {
        Commands::Serve { addr, allow_lan } => {
            let state = DaemonState::new(Some(db_path), allow_lan)?;
            eprintln!("SeaVoice daemon listening on http://{addr}/");
            serve(addr, state).await?;
        }
        Commands::Mcp => {
            let store = SeaVoiceStore::open(&db_path)?;
            run_mcp_stdio(&store)?;
        }
        Commands::History { limit, session, format } => {
            let store = SeaVoiceStore::open(&db_path)?;
            if let Some(sid) = session {
                let entries = store.get_entries(sid)?;
                let chapters = store.get_chapters(sid)?;
                if format.eq_ignore_ascii_case("srt") {
                    println!("{}", render_srt(&entries));
                } else {
                    println!("{}", render_markdown(&format!("Session #{sid}"), &entries, &chapters));
                }
            } else {
                let sessions = store.list_sessions(limit)?;
                println!("{}", serde_json::to_string_pretty(&sessions)?);
            }
        }
        Commands::Search { query, limit } => {
            let store = SeaVoiceStore::open(&db_path)?;
            let hits = store.search_bm25(&query, limit)?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        Commands::Models => {
            let store = LocalModelStore::new(data_dir.join("models"));
            let manifest = store.load_manifest()?;
            println!("{}", serde_json::to_string_pretty(&manifest)?);
        }
    }
    Ok(())
}
