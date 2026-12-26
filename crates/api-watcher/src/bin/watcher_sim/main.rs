//! `watcher-sim`: replays exported request logs plus synthetic scenarios through the API watcher
//! and scores its bans, for one configuration (`run`) or a grid of them (`sweep`).
//!
//! ```text
//! watcher-sim prepare export.tsv.zst replay.bin
//! watcher-sim run --data replay.bin
//! watcher-sim sweep --data replay.bin --min-top-net-share 0.6,0.8 --max-v6-share 0.02,0.05
//! ```

mod data;
mod model;
mod scenarios;
mod sim;

use std::io::Write as _;
use std::path::PathBuf;

use api_watcher::{Config, KeyMode};
use clap::{Parser, Subcommand};

use crate::data::BoxError;
use crate::scenarios::Expect;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args, Clone)]
struct Grid {
    /// headers, headers-shape or headers-ua.
    #[arg(long, value_delimiter = ',', default_value = "headers")]
    key_mode: Vec<String>,
    #[arg(long, value_delimiter = ',', default_value = "2.0")]
    over_limit: Vec<f64>,
    #[arg(long, value_delimiter = ',', default_value = "50")]
    min_ips: Vec<usize>,
    #[arg(long, value_delimiter = ',', default_value = "0.2")]
    max_ip_share: Vec<f64>,
    #[arg(long, value_delimiter = ',', default_value = "20")]
    min_net_ips: Vec<usize>,
    #[arg(long, value_delimiter = ',', default_value = "20")]
    min_net_ips_v6: Vec<usize>,
    /// Least user agent switch share of a rotating address; 0 turns rotation off.
    #[arg(long, value_delimiter = ',', default_value = "0.5")]
    min_ua_switch_share: Vec<f64>,
    #[arg(long, value_delimiter = ',', default_value = "10")]
    tau_min: Vec<u64>,
    /// Exclusive share for address bans; 0 turns them off.
    #[arg(long, value_delimiter = ',', default_value = "0")]
    ip_ban_exclusive: Vec<f64>,
    /// Surge factor for fresh-address bans and alerts; 0 turns them off.
    #[arg(long, value_delimiter = ',', default_value = "20")]
    surge_factor: Vec<f64>,
    #[arg(long, value_delimiter = ',', default_value = "0.8")]
    min_burst_share: Vec<f64>,
}

#[derive(clap::Args)]
struct Replay {
    #[arg(long)]
    data: PathBuf,
    /// Only these scenarios (default: all).
    #[arg(long, value_delimiter = ',')]
    scenario: Vec<String>,
    /// Replay only from this many hours after the first request.
    #[arg(long)]
    from_hours: Option<u64>,
    #[arg(long)]
    to_hours: Option<u64>,
    /// Count requests only from this many hours after the first replayed one: the hours before
    /// warm up the sites' history.
    #[arg(long, default_value = "0")]
    score_from_hours: u64,
}

#[derive(Subcommand)]
enum Command {
    /// Parses the TSV export into the binary replay file.
    Prepare { input: PathBuf, output: PathBuf },
    /// Replays with one configuration and prints everything it did.
    Run {
        #[command(flatten)]
        replay: Replay,
        #[command(flatten)]
        grid: Grid,
    },
    /// Replays every combination of the given values and ranks them.
    Sweep {
        #[command(flatten)]
        replay: Replay,
        #[command(flatten)]
        grid: Grid,
        #[arg(long, default_value = "16")]
        threads: usize,
    },
}

fn key_mode(name: &str) -> Result<KeyMode, BoxError> {
    match name {
        "headers" => Ok(KeyMode::Headers),
        "headers-shape" => Ok(KeyMode::HeadersShape),
        "headers-ua" => Ok(KeyMode::HeadersUserAgent),
        _ => Err(format!("unknown key mode {name}").into()),
    }
}

fn configs(grid: &Grid) -> Result<Vec<Config>, BoxError> {
    let mut out = vec![Config::default()];
    macro_rules! expand {
        ($values:expr, |$c:ident, $v:ident| $set:expr) => {{
            let mut next = Vec::new();
            for base in &out {
                for &$v in $values {
                    let mut $c = base.clone();
                    $set;
                    next.push($c);
                }
            }
            out = next;
        }};
    }
    let modes = grid
        .key_mode
        .iter()
        .map(|m| key_mode(m))
        .collect::<Result<Vec<_>, _>>()?;
    expand!(&modes, |c, v| c.key_mode = v);
    expand!(&grid.over_limit, |c, v| c.over_limit = v);
    expand!(&grid.min_ips, |c, v| c.min_ips = v);
    expand!(&grid.max_ip_share, |c, v| c.max_ip_share = v);
    expand!(&grid.min_net_ips, |c, v| c.min_net_ips = v);
    expand!(&grid.min_net_ips_v6, |c, v| c.min_net_ips_v6 = v);
    expand!(&grid.min_ua_switch_share, |c, v| c.min_ua_switch_share =
        (v > 0.0).then_some(v));
    expand!(&grid.tau_min, |c, v| c.tau_ms = v.saturating_mul(60_000));
    expand!(&grid.ip_ban_exclusive, |c, v| c.ip_ban_exclusive =
        (v > 0.0).then_some(v));
    expand!(&grid.surge_factor, |c, v| c.surge_factor =
        (v > 0.0).then_some(v));
    expand!(&grid.min_burst_share, |c, v| c.min_burst_share = v);
    Ok(out)
}

fn describe(c: &Config) -> String {
    format!(
        "{:?} over={} ips>={} ip<={} net_ips>={}/{} switch>={:?} tau={}m ipban={:?} surge={:?} burst>={}",
        c.key_mode,
        c.over_limit,
        c.min_ips,
        c.max_ip_share,
        c.min_net_ips,
        c.min_net_ips_v6,
        c.min_ua_switch_share,
        c.tau_ms / 60_000,
        c.ip_ban_exclusive,
        c.surge_factor,
        c.min_burst_share
    )
}

struct Loaded {
    data: data::Data,
    model: model::ChargeModel,
    scenarios: Vec<scenarios::Scenario>,
    synthetic: Vec<scenarios::SimEvent>,
    range: Option<(u64, u64)>,
    score_from_ms: u64,
}

fn load(replay: &Replay) -> Result<Loaded, BoxError> {
    let data = data::load(&replay.data)?;
    let first = data.records.first().map_or(0, |r| r.ts_ms);
    let day = 24 * 60 * 60_000;
    let base = first.checked_div(day).unwrap_or(0).saturating_mul(day);
    let model = model::ChargeModel::new(&data.tables.routes);
    let hour = 60 * 60_000_u64;
    let start = first.saturating_add(replay.from_hours.unwrap_or(0).saturating_mul(hour));
    let score_from_ms = start.saturating_add(replay.score_from_hours.saturating_mul(hour));
    // Scenarios run after the warm-up, on a day boundary like before.
    let scenario_base = if replay.score_from_hours == 0 && replay.from_hours.is_none() {
        base
    } else {
        score_from_ms
            .checked_div(day)
            .unwrap_or(0)
            .saturating_mul(day)
    };
    let (scenarios, synthetic) =
        scenarios::build(&data.tables.routes, scenario_base, &replay.scenario);
    let range = (replay.from_hours.is_some() || replay.to_hours.is_some()).then(|| {
        (
            first.saturating_add(replay.from_hours.unwrap_or(0).saturating_mul(hour)),
            replay
                .to_hours
                .map_or(u64::MAX, |h| first.saturating_add(h.saturating_mul(hour))),
        )
    });
    Ok(Loaded {
        data,
        model,
        scenarios,
        synthetic,
        range,
        score_from_ms,
    })
}

#[expect(clippy::too_many_lines, reason = "the report, section by section")]
fn print_report(
    out: &mut impl std::io::Write,
    loaded: &Loaded,
    config: &Config,
    report: &sim::Report,
) -> Result<(), BoxError> {
    let score = sim::score(&loaded.scenarios, report);
    writeln!(out, "config: {}", describe(config))?;
    writeln!(
        out,
        "replayed in {:.0} s | clean={} caught={:.3} hard={:.3} collateral={} crowd_blocked={}\n",
        report.seconds,
        score.clean,
        score.caught,
        score.caught_hard,
        score.collateral,
        score.crowd_blocked
    )?;
    writeln!(out, "SCENARIOS")?;
    for (s, r) in loaded.scenarios.iter().zip(&report.scenarios) {
        let verdict = match s.expect {
            Expect::Ban if r.attacker.blocked_unit_share() >= 0.5 => "ok",
            Expect::Ban => "MISSED",
            Expect::NoBan if r.attacker.blocked == 0 && r.users.blocked == 0 => "ok",
            Expect::NoBan => "FALSE BAN",
            Expect::Hard if r.attacker.blocked > 0 => "caught",
            Expect::Hard => "missed (hard)",
        };
        writeln!(
            out,
            "  {:<20} {:<13} attacker {:>8} req, {:>5.1}% of cost blocked, first block {:>6} | users blocked {}/{}\n  {:<20} {}",
            s.name,
            verdict,
            r.attacker.requests,
            r.attacker.blocked_unit_share() * 100.0,
            r.first_block_after_ms
                .map_or_else(|| "-".to_owned(), |ms| format!("{}s", ms / 1000)),
            r.users.blocked,
            r.users.requests,
            "",
            s.about
        )?;
    }
    writeln!(out, "\nKNOWN POOLS IN REAL TRAFFIC")?;
    let mut pools: Vec<_> = report.known_pools.iter().collect();
    pools.sort_by_key(|(_, t)| core::cmp::Reverse(t.requests));
    for (actor, t) in pools.iter().take(12) {
        writeln!(
            out,
            "  {:<50} {:>9} req, {:>9} blocked, {:>5.1}% of cost blocked",
            actor,
            t.requests,
            t.blocked,
            t.blocked_unit_share() * 100.0
        )?;
    }
    writeln!(
        out,
        "\nREAL TRAFFIC OUTSIDE KNOWN POOLS: {} req, {} blocked",
        report.real.requests, report.real.blocked
    )?;
    let mut collateral: Vec<_> = report.collateral.iter().collect();
    collateral.sort_by_key(|(_, t)| core::cmp::Reverse(t.blocked));
    for (actor, t) in collateral.iter().take(25) {
        writeln!(out, "  blocked {:>8}  {}", t.blocked, actor)?;
    }
    writeln!(
        out,
        "\nKNOWN POOLS' RETURNING ADDRESSES BLOCKED (likely real visitors)"
    )?;
    for (actor, t) in &report.returning_blocked {
        writeln!(out, "  {:<50} {:>9} blocked", actor, t.blocked)?;
    }
    writeln!(out, "\nALERTS ({})", report.alerts.len())?;
    let first_ms = loaded.data.records.first().map_or(0, |r| r.ts_ms);
    for alert in report.alerts.iter().take(60) {
        #[expect(clippy::cast_precision_loss, reason = "hours for display")]
        let hours = alert.at_ms.saturating_sub(first_ms) as f64 / 3_600_000.0;
        writeln!(
            out,
            "  +{:>5.1}h {:<32} {} used {} > {}x{} | hour_ips={} baseline={:.0} fresh={} share={:.2} burst={:.2} | ips={} dense={:.2} rot={:.2}",
            hours,
            alert.key.to_string(),
            alert.bucket,
            alert.used,
            config.over_limit,
            alert.quota.limit,
            alert.hour_ips,
            alert.baseline_ips,
            alert.fresh_ips,
            alert.fresh_share,
            alert.burst_share,
            alert.stats.ips,
            alert.stats.dense_share,
            alert.stats.rotating_share,
        )?;
    }
    writeln!(out, "\nBANS ({})", report.bans.len())?;
    let first = loaded.data.records.first().map_or(0, |r| r.ts_ms);
    for ban in report.bans.iter().take(60) {
        let r = &ban.reason;
        #[expect(clippy::cast_precision_loss, reason = "hours for display")]
        let hours = ban.from_ms.saturating_sub(first) as f64 / 3_600_000.0;
        writeln!(
            out,
            "  +{:>5.1}h {:<28} {}{}m {:?} nets={} key_ips={} ips={} | {} used {} (part {:.2}) > {}x{} per {}m | ips={} dense={:.2}/{} rot={:.2} top3={:.2} v6={:.2} uas={} top_ua={:.2} | {}",
            hours,
            ban.key.to_string(),
            if ban.repeat { "repeat " } else { "" },
            (ban.until_ms.saturating_sub(ban.from_ms)) / 60_000,
            ban.scope,
            ban.nets.len(),
            ban.key_ips.len(),
            ban.ips.len(),
            r.bucket,
            r.used,
            r.part_share,
            config.over_limit,
            r.quota.limit,
            r.quota.period_ms / 60_000,
            r.stats.ips,
            r.stats.dense_share,
            r.stats.dense_ips,
            r.stats.rotating_share,
            r.stats.top_net_share,
            r.stats.v6_share,
            r.stats.user_agents,
            r.stats.top_user_agent_share,
            r.top_user_agents
                .iter()
                .map(|u| u.chars().take(40).collect::<String>())
                .collect::<Vec<_>>()
                .join(" / ")
        )?;
        writeln!(
            out,
            "           nets: {}",
            ban.nets
                .iter()
                .take(12)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" ")
        )?;
    }
    Ok(())
}

fn main() -> Result<(), BoxError> {
    let cli = Cli::parse();
    let mut out = std::io::stdout().lock();
    match cli.command {
        Command::Prepare { input, output } => {
            let (records, skipped) = data::prepare(&input, &output)?;
            writeln!(out, "{records} records, {skipped} lines skipped")?;
        }
        Command::Run { replay, grid } => {
            let loaded = load(&replay)?;
            for config in configs(&grid)? {
                let report = sim::run(
                    &config,
                    &loaded.data,
                    &loaded.model,
                    &loaded.scenarios,
                    &loaded.synthetic,
                    loaded.range,
                    loaded.score_from_ms,
                );
                print_report(&mut out, &loaded, &config, &report)?;
                writeln!(out)?;
            }
        }
        Command::Sweep {
            replay,
            grid,
            threads,
        } => sweep(&mut out, &replay, &grid, threads)?,
    }
    Ok(())
}

/// Replays every configuration of `grid` on `threads` threads and prints them best first.
fn sweep(
    out: &mut impl std::io::Write,
    replay: &Replay,
    grid: &Grid,
    threads: usize,
) -> Result<(), BoxError> {
    let loaded = load(replay)?;
    let configs = configs(grid)?;
    writeln!(
        out,
        "{} configurations on {} threads",
        configs.len(),
        threads
    )?;
    let chunks: Vec<&[Config]> = configs
        .chunks(configs.len().div_ceil(threads.max(1)).max(1))
        .collect();
    let mut results: Vec<(Config, sim::Score, usize, Vec<String>)> = Vec::new();
    std::thread::scope(|scope| -> Result<(), BoxError> {
        let mut handles = Vec::new();
        for chunk in chunks {
            let loaded = &loaded;
            handles.push(std::thread::Builder::new().spawn_scoped(scope, move || {
                chunk
                    .iter()
                    .map(|config| {
                        let report = sim::run(
                            config,
                            &loaded.data,
                            &loaded.model,
                            &loaded.scenarios,
                            &loaded.synthetic,
                            loaded.range,
                            loaded.score_from_ms,
                        );
                        let score = sim::score(&loaded.scenarios, &report);
                        let mut pools: Vec<String> = report
                            .known_pools
                            .iter()
                            .filter(|(_, t)| t.blocked > 0)
                            .map(|(a, t)| format!("{a}:{:.0}%", t.blocked_unit_share() * 100.0))
                            .collect();
                        pools.sort();
                        (config.clone(), score, report.bans.len(), pools)
                    })
                    .collect::<Vec<_>>()
            })?);
        }
        for handle in handles {
            results.extend(
                handle
                    .join()
                    .map_err(|e| format!("sweep thread panicked: {e:?}"))?,
            );
        }
        Ok(())
    })?;
    results.sort_by(|a, b| {
        b.1.clean
            .cmp(&a.1.clean)
            .then(b.1.caught.total_cmp(&a.1.caught))
            .then(b.1.caught_hard.total_cmp(&a.1.caught_hard))
    });
    for (config, score, bans, pools) in &results {
        writeln!(
            out,
            "clean={:<5} caught={:.3} hard={:.3} collateral={:<6} crowd={:<6} bans={:<4} | {} | pools {}",
            score.clean,
            score.caught,
            score.caught_hard,
            score.collateral,
            score.crowd_blocked,
            bans,
            describe(config),
            pools.join(" ")
        )?;
    }
    Ok(())
}
