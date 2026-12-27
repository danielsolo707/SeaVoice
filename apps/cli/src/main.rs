//! Unified SeaVoice CLI (`seavoice serve`, `mcp`, `history`, `search`, `models`, `auth`, `catalog`, `usage`).

use clap::{Parser, Subcommand};
use engine_daemon::{serve, DaemonState};
use engine_local_models::LocalModelStore;
use engine_mcp::{read_privacy_mode_readonly, run_self_check, run_stdio, McpContext};
use engine_providers::{
    read_connected_provider_ids_readonly, AccountUpsertReq, CatalogStore, ModelType, VaultV2,
};
use engine_storage::{render_markdown, render_srt, SeaVoiceStore};
use std::io::Read;
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "seavoice", version, about = "SeaVoice — Real-Time Live Subtitle Translation (local & cloud)")]
struct Cli {
    /// Custom SeaVoice data directory
    #[arg(long)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum AuthCommands {
    /// List connected cloud accounts (redacted metadata only)
    List {
        #[arg(long)]
        provider: Option<String>,
    },
    /// Save or update an API key in Windows DPAPI Vault v2
    Login {
        #[arg(long)]
        provider: String,
        #[arg(long, default_value = "Default")]
        label: String,
        #[arg(long)]
        api_key: Option<String>,
        #[arg(long)]
        base_url: Option<String>,
    },
    /// Remove a saved account by ID
    Logout {
        account_id: String,
    },
    /// Activate a saved account by ID
    Switch {
        account_id: String,
    },
}

#[derive(Subcommand)]
enum CatalogCommands {
    /// List providers in the models.dev v2 catalog
    Providers {
        #[arg(long, default_value = "")]
        q: String,
        #[arg(long, rename_all = "kebab-case")]
        modality: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Search models across the embedded 11,957+ catalog
    Search {
        query: String,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long, rename_all = "kebab-case")]
        model_type: Option<String>,
        #[arg(long)]
        free: bool,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Refresh the local models.dev v2 catalog cache with ETag/SHA-256
    Refresh,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the local Engine Daemon (OBS Browser Source SSE + REST API + LAN Companion)
    Serve {
        #[arg(long, default_value = "127.0.0.1:8787")]
        addr: SocketAddr,
        #[arg(long)]
        allow_lan: bool,
        /// Enable the opt-in localhost-only Streamable HTTP MCP endpoint (/mcp)
        #[arg(long)]
        enable_http_mcp: bool,
    },
    /// Start the strict read-only Model Context Protocol (MCP) server over stdio
    Mcp {
        /// Run an in-process MCP protocol, annotation, and schema self-check and exit
        #[arg(long)]
        self_check: bool,
    },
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
    /// Manage DPAPI-encrypted cloud provider accounts
    Auth {
        #[command(subcommand)]
        action: AuthCommands,
    },
    /// Browse and refresh the complete models.dev v2 cloud catalog
    Catalog {
        #[command(subcommand)]
        action: CatalogCommands,
    },
    /// Show cloud token, audio, and estimated USD cost usage summary
    Usage {
        #[arg(long, default_value = "today")]
        range: String,
        #[arg(long)]
        session: Option<i64>,
    },
}

fn resolve_data_dir(custom: Option<PathBuf>) -> PathBuf {
    custom.unwrap_or_else(|| {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("SeaVoice")
    })
}

fn range_since_ts(range: &str) -> f64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    match range {
        "today" => (now - 86_400.0).max(0.0),
        "7d" => (now - 7.0 * 86_400.0).max(0.0),
        "30d" => (now - 30.0 * 86_400.0).max(0.0),
        _ => 0.0,
    }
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
        Commands::Serve {
            addr,
            allow_lan,
            enable_http_mcp,
        } => {
            let state = DaemonState::new(Some(db_path), allow_lan)?;
            if enable_http_mcp {
                state.pipeline_cfg.lock().mcp_http_enabled = true;
            }
            eprintln!("SeaVoice daemon listening on http://{addr}/");
            serve(addr, state).await?;
        }
        Commands::Mcp { self_check } => {
            // Strict least-privilege read-only startup:
            // - Opens SQLite read-only (never creates/migrates files or contends on WAL writes)
            // - Never opens VaultV2 or invokes DPAPI; peeks only public provider_ids
            let store = SeaVoiceStore::open_read_only_if_exists(&db_path)?;
            let catalog = CatalogStore::open(&data_dir, None);
            let connected = read_connected_provider_ids_readonly(&data_dir);
            let models_root = data_dir.join("models");
            let privacy_mode = read_privacy_mode_readonly(&data_dir);
            let ctx = McpContext {
                store: store.as_ref(),
                catalog: Some(&catalog),
                connected_providers: &connected,
                models_root: Some(models_root.as_path()),
                live_snapshot: None,
                privacy_mode,
            };
            if self_check {
                let report = run_self_check(&ctx);
                println!("{}", serde_json::to_string_pretty(&report)?);
                if !report.ok {
                    std::process::exit(1);
                }
            } else {
                run_stdio(&ctx)?;
            }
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
        Commands::Auth { action } => {
            let vault = VaultV2::open(&data_dir);
            match action {
                AuthCommands::List { provider } => {
                    let list = vault.list_accounts(provider.as_deref());
                    println!("{}", serde_json::to_string_pretty(&list)?);
                }
                AuthCommands::Login { provider, label, api_key, base_url } => {
                    let key = match api_key {
                        Some(k) => k,
                        None => {
                            let mut buf = String::new();
                            std::io::stdin().read_to_string(&mut buf)?;
                            buf.trim().to_string()
                        }
                    };
                    if key.trim().is_empty() {
                        return Err("API key cannot be empty (pass --api-key or pipe via stdin)".into());
                    }
                    let acc = vault.upsert_account(AccountUpsertReq {
                        id: None,
                        provider_id: provider,
                        label: Some(label),
                        auth_kind: None,
                        api_key: Some(key),
                        clear_key: false,
                        base_url,
                        auth_header_mode: None,
                        setup_vars: None,
                        extra_headers: None,
                        default_models: None,
                        activate: Some(true),
                    })?;
                    println!("{}", serde_json::to_string_pretty(&acc)?);
                }
                AuthCommands::Logout { account_id } => {
                    let (removed, replacement) = vault.remove_account(&account_id)?;
                    println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                        "removed": removed,
                        "replacement_id": replacement,
                    }))?);
                }
                AuthCommands::Switch { account_id } => {
                    let acc = vault.activate_account(&account_id)?;
                    println!("{}", serde_json::to_string_pretty(&acc)?);
                }
            }
        }
        Commands::Catalog { action } => {
            let catalog = CatalogStore::open(&data_dir, None);
            match action {
                CatalogCommands::Providers { q, modality, limit } => {
                    let mod_f = modality.as_deref().and_then(ModelType::from_filter);
                    let list: Vec<_> = catalog
                        .list_providers(&q, mod_f, false)
                        .into_iter()
                        .take(limit)
                        .collect();
                    println!("{}", serde_json::to_string_pretty(&list)?);
                }
                CatalogCommands::Search { query, provider, model_type, free, limit } => {
                    let mod_f = model_type.as_deref().and_then(ModelType::from_filter);
                    let (total, models) = catalog.search_models(
                        provider.as_deref(),
                        &query,
                        mod_f,
                        free,
                        false,
                        false,
                        limit,
                        0,
                    );
                    println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                        "total": total,
                        "models": models,
                    }))?);
                }
                CatalogCommands::Refresh => {
                    let http = reqwest::Client::builder()
                        .timeout(std::time::Duration::from_secs(30))
                        .build()?;
                    let (changed, meta) = catalog.refresh(&http, true).await?;
                    println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                        "changed": changed,
                        "meta": meta,
                    }))?);
                }
            }
        }
        Commands::Usage { range, session } => {
            let store = SeaVoiceStore::open(&db_path)?;
            let summary = store.usage_summary(range_since_ts(&range), session)?;
            println!("{}", serde_json::to_string_pretty(&summary)?);
        }
    }
    Ok(())
}
