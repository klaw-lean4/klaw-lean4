mod fetcher;
mod nts;
mod rate;
mod targets;
mod xml_util;

use anyhow::{anyhow, Context, Result};
use chrono::Local;
use clap::{Parser, ValueEnum};
use fetcher::{run_target, FetchConfig, StatusStore};
use rate::RateLimiter;
use reqwest::Client;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use targets::{find_target, TargetSpec, Tier, TARGETS};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum TierFilter {
    Existing,
    Core,
    Bulk,
    All,
}

#[derive(Debug, Parser)]
#[command(name = "klaw-fetch", about = "law.go.kr OpenAPI full snapshot collector (Rust)")]
struct Cli {
    /// Snapshot output root directory (e.g. snap/2026-12-14)
    #[arg(long)]
    snapshot: PathBuf,

    /// Previous snapshot directory for hardlink/copy reuse of unchanged body XMLs
    #[arg(long)]
    reuse_from: Option<PathBuf>,

    /// law.go.kr OpenAPI base URL
    #[arg(long, default_value = "https://www.law.go.kr/DRF")]
    base_url: String,

    /// law.go.kr OC key (prefer KLAW_OC env var or --oc-file so keys stay out of ps/history)
    #[arg(long)]
    oc: Option<String>,

    /// Path to file containing law.go.kr OC key (never logged)
    #[arg(long)]
    oc_file: Option<PathBuf>,

    /// Global max requests per second (clamped to [1.0, 20.0])
    #[arg(long, default_value_t = 4.0)]
    rps: f64,

    /// Max concurrent HTTP workers (paced by global rate limiter)
    #[arg(long, default_value_t = 4)]
    workers: usize,

    /// Which tier of targets to run
    #[arg(long, value_enum, default_value_t = TierFilter::All)]
    tier: TierFilter,

    /// Comma-separated list of target dir_names (overrides --tier)
    #[arg(long)]
    targets: Option<String>,

    /// Optional max items per target (0 = all). Also caps list pages for fast smoke tests.
    #[arg(long, default_value_t = 0)]
    limit: usize,

    /// Force list-only mode even for body targets
    #[arg(long, default_value_t = false)]
    list_only: bool,

    /// Print selected targets and exit
    #[arg(long, default_value_t = false)]
    dry_run: bool,

    /// Also fetch 국세법령정보시스템 (taxlaw.nts.go.kr) bodies for prec, ntsCgmExpc, moefCgmExpc
    #[arg(long, default_value_t = false)]
    include_nts: bool,

    /// Max requests per second to taxlaw.nts.go.kr (clamped to [0.5, 5.0])
    #[arg(long, default_value_t = 3.0)]
    nts_rps: f64,

    /// Max concurrent workers for taxlaw.nts.go.kr
    #[arg(long, default_value_t = 4)]
    nts_workers: usize,

    /// Circuit breaker: stop NTS requests after N consecutive failures (0 = disable)
    #[arg(long, default_value_t = 30)]
    nts_max_consecutive_fails: usize,

    /// Optional cap on live NTS body requests per target (0 = unlimited)
    #[arg(long, default_value_t = 0)]
    nts_limit: usize,

    /// Optional staging directory with pre-scraped NTS XMLs (hardlinked before fetching)
    #[arg(long)]
    nts_staging: Option<PathBuf>,

    /// taxlaw.nts.go.kr action.do URL
    #[arg(long, default_value = nts::DEFAULT_ACTION_URL)]
    nts_action_url: String,

    /// law.go.kr precInfoP.do URL for prec -> ntstDcmId redirect lookup
    #[arg(long, default_value = nts::DEFAULT_LAW_PREC_URL)]
    nts_law_prec_url: String,
}

fn resolve_oc(
    oc_arg: Option<&str>,
    oc_file: Option<&PathBuf>,
    klaw_oc_env: Option<&str>,
    law_oc_env: Option<&str>,
) -> Result<String> {
    if let Some(v) = oc_arg {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    if let Some(p) = oc_file {
        let s = std::fs::read_to_string(p)
            .with_context(|| format!("failed to read --oc-file {}", p.display()))?;
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    for env_val in [klaw_oc_env, law_oc_env].into_iter().flatten() {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    Err(anyhow!(
        "provide --oc, --oc-file, KLAW_OC, or LAW_OC environment variable"
    ))
}

fn read_oc(oc_arg: Option<&str>, oc_file: Option<&PathBuf>) -> Result<String> {
    let klaw_oc = std::env::var("KLAW_OC").ok();
    let law_oc = std::env::var("LAW_OC").ok();
    resolve_oc(oc_arg, oc_file, klaw_oc.as_deref(), law_oc.as_deref())
}

fn select_targets(cli: &Cli) -> Result<Vec<&'static TargetSpec>> {
    if let Some(spec_str) = &cli.targets {
        let mut out = Vec::new();
        for raw in spec_str.split(',') {
            let name = raw.trim();
            if name.is_empty() {
                continue;
            }
            let t = find_target(name).ok_or_else(|| anyhow!("unknown target: {name}"))?;
            out.push(t);
        }
        return Ok(out);
    }
    Ok(TARGETS
        .iter()
        .filter(|t| match cli.tier {
            TierFilter::Existing => t.tier == Tier::Existing,
            TierFilter::Core => t.tier == Tier::Core,
            TierFilter::Bulk => t.tier == Tier::Bulk,
            TierFilter::All => true,
        })
        .collect())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let selected = select_targets(&cli)?;
    if selected.is_empty() {
        return Err(anyhow!("no targets selected"));
    }

    if cli.dry_run {
        println!("Selected {} targets:", selected.len());
        for (i, t) in selected.iter().enumerate() {
            println!("  {:2}. {:20} tier={:?} api_target={}", i + 1, t.dir_name, t.tier, t.api_target);
        }
        return Ok(());
    }

    let oc = read_oc(cli.oc.as_deref(), cli.oc_file.as_ref())?;
    let base_url = cli.base_url.trim_end_matches('/').to_string();
    let rps = cli.rps.clamp(1.0, 20.0);
    if (rps - cli.rps).abs() > f64::EPSILON {
        eprintln!("WARN: clamped rps={} to {}", cli.rps, rps);
    }

    std::fs::create_dir_all(&cli.snapshot)
        .with_context(|| format!("create snapshot dir {}", cli.snapshot.display()))?;

    let client = Client::builder()
        .user_agent("klaw-law-fetch/1.0")
        .pool_max_idle_per_host(cli.workers.max(16))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()?;

    let limiter = Arc::new(RateLimiter::new(rps));
    let status = Arc::new(StatusStore::new(&cli.snapshot));
    let shutdown = Arc::new(AtomicBool::new(false));

    // Graceful shutdown on SIGINT / SIGTERM
    {
        let sd = shutdown.clone();
        tokio::spawn(async move {
            #[cfg(unix)]
            {
                let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("install SIGTERM handler");
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            #[cfg(not(unix))]
            {
                let _ = tokio::signal::ctrl_c().await;
            }
            eprintln!("\n[signal] shutdown requested; finishing in-flight requests cleanly...");
            sd.store(true, Ordering::Relaxed);
        });
    }

    let cfg = FetchConfig {
        oc,
        base_url,
        snapshot: cli.snapshot.clone(),
        reuse_from: cli.reuse_from.clone(),
        rps,
        workers: cli.workers.max(1),
        limit: cli.limit,
        list_only_override: cli.list_only,
        include_nts: cli.include_nts,
        nts_rps: cli.nts_rps.clamp(0.5, 5.0),
        nts_workers: cli.nts_workers.max(1),
        nts_max_consecutive_fails: cli.nts_max_consecutive_fails,
        nts_limit: cli.nts_limit,
        nts_staging: cli.nts_staging.clone(),
        nts_endpoints: nts::NtsEndpointConfig {
            action_url: cli.nts_action_url.clone(),
            law_prec_url: cli.nts_law_prec_url.clone(),
        },
    };

    println!(
        "=== klaw-fetch started at {} | snap={} | targets={} | rps={} | workers={} ===",
        Local::now().to_rfc3339(),
        cfg.snapshot.display(),
        selected.len(),
        cfg.rps,
        cfg.workers
    );

    let mut target_errors = 0usize;
    for (idx, spec) in selected.iter().enumerate() {
        if shutdown.load(Ordering::Relaxed) {
            println!("[stop] interrupted before target {}", spec.dir_name);
            break;
        }
        println!(
            "\n--- [{}/{}] {} (tier={:?}, api_target={}) ---",
            idx + 1,
            selected.len(),
            spec.dir_name,
            spec.tier,
            spec.api_target
        );
        if let Err(e) = run_target(&client, &limiter, &status, &cfg, spec, &shutdown).await {
            target_errors += 1;
            eprintln!("[ERROR] target={} failed: {}", spec.dir_name, e);
            status
                .update(
                    spec.dir_name,
                    serde_json::json!({
                        "phase": "error",
                        "error": e.to_string(),
                    }),
                )
                .await;
        }
    }

    println!(
        "=== klaw-fetch finished at {} | target_errors={} ===",
        Local::now().to_rfc3339(),
        target_errors
    );
    if target_errors > 0 {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oc_precedence_prefers_cli_then_file_then_klaw_then_law() {
        assert_eq!(
            resolve_oc(Some("cli"), None, Some("klaw"), Some("law")).unwrap(),
            "cli"
        );
        assert_eq!(
            resolve_oc(Some("  "), None, Some("klaw"), Some("law")).unwrap(),
            "klaw"
        );
        assert_eq!(
            resolve_oc(None, None, Some(""), Some("law")).unwrap(),
            "law"
        );
        assert!(resolve_oc(None, None, None, None).is_err());
    }
}
