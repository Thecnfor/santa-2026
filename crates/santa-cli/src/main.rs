use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use rayon::prelude::*;
use santa_core::{BksVault, analyze_liveness, load_puzzles};
use santa_engines::cluster_lns::ClusterLnsEngine;
use santa_engines::lineage_recomb::LineageRecombEngine;
use santa_engines::reg_triwalk::RegTriwalkEngine;
use santa_engines::{EngineConfig, OptimizationEngine};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "santa",
    about = "Santa 2026 Elf Calculator Solver & Portfolio CLI"
)]
struct Cli {
    #[arg(long, default_value = "data/raw/puzzles.csv")]
    puzzles: PathBuf,

    #[arg(long, default_value = "data/meta/families.csv")]
    families: PathBuf,

    #[arg(long, default_value = "data/bks/best_submission.csv")]
    bks: PathBuf,

    #[arg(long, default_value = "data/bks/lineage_pool.json")]
    pool_out: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Ingest one or more CSV or JSON program files, verify all programs, and update BKS + lineage pool
    Ingest {
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        #[arg(long, default_value_t = 4)]
        max_slack: usize,
    },
    /// Verify the current BKS submission CSV and print family & register-wall statistics
    Verify {
        #[arg(long)]
        submission: Option<PathBuf>,
    },
    /// Print top bottleneck puzzles by instruction length and register wall pressure
    Atlas {
        #[arg(long, default_value_t = 30)]
        top: usize,
        #[arg(long)]
        only_at_wall: bool,
    },
    /// Run the engine portfolio in parallel and commit improvements to the BKS vault
    Optimize {
        #[arg(long, default_value_t = 5.0)]
        budget_secs: f64,
        #[arg(long, default_value_t = 0)]
        threads: usize,
        #[arg(long)]
        family: Option<String>,
        #[arg(long)]
        only_at_wall: bool,
        /// Restrict optimization to explicit comma-separated puzzle IDs.
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// CSV with id,target_len,bks_len,gap; prioritizes the largest proven gaps.
        #[arg(long)]
        gap_csv: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        min_len: usize,
        #[arg(long)]
        limit_puzzles: Option<usize>,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value = "all")]
        engine: String,
    },
    /// Schedule an explicit value set into a program (stdin JSON: {id, values})
    SchedSet {
        /// Seconds for the annealing scheduler
        #[arg(long, default_value_t = 5.0)]
        budget_secs: f64,
    },
}

fn selected_engines(name: &str) -> Result<Vec<Box<dyn OptimizationEngine>>> {
    let mut out: Vec<Box<dyn OptimizationEngine>> = Vec::new();
    match name {
        "all" => {
            out.push(Box::new(RegTriwalkEngine));
            out.push(Box::new(LineageRecombEngine));
            out.push(Box::new(ClusterLnsEngine));
        }
        "triwalk" => out.push(Box::new(RegTriwalkEngine)),
        "recomb" => out.push(Box::new(LineageRecombEngine)),
        "lns" => out.push(Box::new(ClusterLnsEngine)),
        other => bail!("unknown engine '{other}' (expected all, triwalk, recomb, or lns)"),
    }
    Ok(out)
}

fn save_vault_safely(vault: &BksVault, path: &Path) -> Result<()> {
    let tmp = path.with_extension("csv.tmp");
    vault.write_submission_csv(&tmp)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

fn hash_id(id: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in id.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let puzzles = load_puzzles(&cli.puzzles, Some(&cli.families))?;

    match cli.command {
        Commands::Ingest { inputs, max_slack } => {
            let mut vault = BksVault::new(puzzles);
            if cli.bks.exists() {
                let (v, _) = vault.ingest_submission_csv(&cli.bks, max_slack)?;
                println!(
                    "Loaded existing BKS: {v} valid programs, score = {}",
                    vault.total_score()
                );
            }
            for path in &inputs {
                if !path.exists() {
                    eprintln!("Warning: {} does not exist, skipping", path.display());
                    continue;
                }
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if ext == "json" {
                    let (v, imp) = vault.ingest_pool_json(path, max_slack)?;
                    println!(
                        "Ingested JSON {}: {v} valid programs ({imp} improvements) -> total score = {}",
                        path.display(),
                        vault.total_score()
                    );
                } else {
                    let (v, imp) = vault.ingest_submission_csv(path, max_slack)?;
                    println!(
                        "Ingested CSV  {}: {v} valid programs ({imp} improvements) -> total score = {}",
                        path.display(),
                        vault.total_score()
                    );
                }
            }
            println!(
                "Final verified BKS coverage: {}/{} puzzles, total score = {}",
                vault.best_programs.len(),
                vault.puzzles.len(),
                vault.total_score()
            );
            let total_pool_progs: usize = vault.lineage_pool.values().map(|v| v.len()).sum();
            println!(
                "Lineage pool diversity: {} total distinct valid programs across {} puzzles",
                total_pool_progs,
                vault.lineage_pool.len()
            );
            vault.write_submission_csv(&cli.bks)?;
            vault.write_lineage_pool_json(&cli.pool_out)?;
            println!("Wrote {} and {}", cli.bks.display(), cli.pool_out.display());
        }
        Commands::Verify { submission } => {
            let sub_path = submission.unwrap_or_else(|| cli.bks.clone());
            let mut vault = BksVault::new(puzzles);
            let (valid, _) = vault.ingest_submission_csv(&sub_path, 0)?;
            println!(
                "Verified {}: {valid}/{} valid puzzles, TOTAL SCORE = {}",
                sub_path.display(),
                vault.puzzles.len(),
                vault.total_score()
            );
            let mut fam_counts: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
            let mut at_48 = 0usize;
            let mut at_48_steps = 0usize;
            for (id, puz) in &vault.puzzles {
                if let Some(prog) = vault.best_programs.get(id) {
                    let prof = analyze_liveness(puz, prog)?;
                    let entry = fam_counts.entry(puz.family.clone()).or_insert((0, 0, 0));
                    entry.0 += 1;
                    entry.1 += prog.len();
                    if prof.peak_registers >= 48 {
                        entry.2 += 1;
                        at_48 += 1;
                        at_48_steps += prog.len();
                    }
                }
            }
            println!(
                "Puzzles at 48-register wall: {at_48}/1000 ({at_48_steps} total instructions)"
            );
            println!(
                "{:<16} {:>8} {:>12} {:>10} {:>10}",
                "Family", "Puzzles", "Instructions", "AvgLen", "At48Wall"
            );
            for (fam, (cnt, insns, wall)) in fam_counts {
                println!(
                    "{:<16} {:>8} {:>12} {:>10.2} {:>10}",
                    fam,
                    cnt,
                    insns,
                    (insns as f64) / (cnt as f64),
                    wall
                );
            }
        }
        Commands::Atlas { top, only_at_wall } => {
            let mut vault = BksVault::new(puzzles);
            let _ = vault.ingest_submission_csv(&cli.bks, 0)?;
            let mut rows = Vec::new();
            for (id, puz) in &vault.puzzles {
                if let Some(prog) = vault.best_programs.get(id) {
                    let prof = analyze_liveness(puz, prog)?;
                    if only_at_wall && prof.peak_registers < 48 {
                        continue;
                    }
                    rows.push((
                        prog.len(),
                        prof.peak_registers,
                        prof.steps_at_limit,
                        prof.longest_run_at_limit,
                        id.clone(),
                        puz.family.clone(),
                        puz.targets.len(),
                    ));
                }
            }
            rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.2.cmp(&a.2)));
            println!(
                "{:<14} {:<14} {:>6} {:>7} {:>6} {:>9} {:>9}",
                "Puzzle", "Family", "Len", "Targets", "PeakR", "Steps@48", "MaxRun@48"
            );
            for (len, peak, s48, r48, id, fam, nt) in rows.into_iter().take(top) {
                println!(
                    "{:<14} {:<14} {:>6} {:>7} {:>6} {:>9} {:>9}",
                    id, fam, len, nt, peak, s48, r48
                );
            }
        }
        Commands::Optimize {
            budget_secs,
            threads,
            family,
            only_at_wall,
            only,
            gap_csv,
            min_len,
            limit_puzzles,
            seed,
            engine,
        } => {
            if !budget_secs.is_finite() || budget_secs <= 0.0 {
                bail!("--budget-secs must be a positive finite number");
            }
            let engines = Arc::new(selected_engines(&engine)?);
            let mut vault = BksVault::new(puzzles);
            if cli.bks.exists() {
                let (valid, _) = vault.ingest_submission_csv(&cli.bks, 4)?;
                println!(
                    "Loaded BKS: {valid} valid programs, score = {}",
                    vault.total_score()
                );
            }
            if cli.pool_out.exists() {
                let (valid, _) = vault.ingest_pool_json(&cli.pool_out, 4)?;
                println!("Loaded lineage pool: {valid} valid programs");
            }

            let mut gaps = std::collections::HashMap::new();
            if let Some(path) = gap_csv {
                let mut rdr = csv::ReaderBuilder::new().from_path(path)?;
                for row in rdr.deserialize::<std::collections::BTreeMap<String, String>>() {
                    let row = row?;
                    let id = row.get("id").cloned().unwrap_or_default();
                    let gap = row
                        .get("gap")
                        .and_then(|v| v.parse::<i64>().ok())
                        .unwrap_or(0);
                    let target = row
                        .get("target_len")
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    if !id.is_empty() {
                        gaps.insert(id, (gap, target));
                    }
                }
            }

            let mut rows = Vec::new();
            for (id, puz) in &vault.puzzles {
                if !only.is_empty() && !only.iter().any(|wanted| wanted == id) {
                    continue;
                }
                let Some(prog) = vault.best_programs.get(id) else {
                    continue;
                };
                if family.as_deref().is_some_and(|f| f != puz.family) {
                    continue;
                }
                if prog.len() < min_len {
                    continue;
                }
                let peak = vault.best_peaks.get(id).copied().unwrap_or(48);
                if only_at_wall && peak < 48 {
                    continue;
                }
                let (gap, target) = gaps.get(id).copied().unwrap_or((0, 0));
                rows.push((gap, Reverse(prog.len()), target, id.clone(), peak));
            }
            rows.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.3.cmp(&b.3))
            });
            if let Some(limit) = limit_puzzles {
                rows.truncate(limit);
            }
            println!("Optimizing {} puzzles with engine(s): {engine}", rows.len());

            let mut jobs = Vec::with_capacity(rows.len());
            for (_gap, _, _target, id, _peak) in rows {
                let puz = vault.puzzles[&id].clone();
                let best = vault.best_programs[&id].clone();
                let mut pool = vault.lineage_pool.get(&id).cloned().unwrap_or_default();
                pool.retain(|p| p != &best);
                pool.insert(0, best.clone());
                jobs.push((id, puz, best, pool));
            }

            let shared = Arc::new(Mutex::new(vault));
            let bks_path = cli.bks.clone();
            let per_engine =
                Duration::from_secs_f64((budget_secs / engines.len() as f64).max(0.001));
            let thread_pool = if threads == 0 {
                rayon::ThreadPoolBuilder::new().build()?
            } else {
                rayon::ThreadPoolBuilder::new()
                    .num_threads(threads)
                    .build()?
            };

            thread_pool.install(|| {
                jobs.par_iter().for_each(|(id, puz, best, lineage)| {
                    if let Ok(sched_res) = santa_sched::reoptimize_program_schedule(
                        puz,
                        best,
                        64,
                        seed.wrapping_add(hash_id(id)),
                    ) {
                        let mut guard = shared.lock().unwrap();
                        let old_len = guard.best_programs.get(id).map_or(0, |p| p.len());
                        let old_peak = guard.best_peaks.get(id).copied().unwrap_or(48);
                        if let Ok(true) = guard.offer_program(id, sched_res.program, 4) {
                            let new_len = guard.best_programs[id].len();
                            let new_peak = guard.best_peaks.get(id).copied().unwrap_or(48);
                            println!(
                                "[IMPROVED] {id}: {old_len} -> {new_len} (peak {old_peak}->{new_peak}) via santa_sched"
                            );
                            let _ = save_vault_safely(&guard, &bks_path);
                        }
                    }
                    for (idx, eng) in engines.iter().enumerate() {
                        let config = EngineConfig {
                            time_budget: per_engine,
                            seed: seed
                                .wrapping_add(hash_id(id))
                                .wrapping_add(idx as u64 * 0x9E37_79B9_7F4A_7C15),
                            accept_lower_peak_equal_len: true,
                        };
                        let Ok(candidates) = eng.optimize(puz, lineage, &config) else {
                            continue;
                        };
                        for cand in candidates {
                            let mut guard = shared.lock().unwrap();
                            let old_len = guard.best_programs.get(id).map_or(0, |p| p.len());
                            let old_peak = guard.best_peaks.get(id).copied().unwrap_or(48);
                            let Ok(improved) = guard.offer_program(id, cand.program.clone(), 4)
                            else {
                                continue;
                            };
                            if !improved {
                                continue;
                            }
                            let new_len = guard.best_programs[id].len();
                            let new_peak = guard.best_peaks.get(id).copied().unwrap_or(48);
                            println!(
                                "[IMPROVED] {id}: {old_len} -> {new_len} (peak {old_peak}->{new_peak}) via {}",
                                cand.engine_name
                            );
                            if let Err(e) = save_vault_safely(&guard, &bks_path) {
                                eprintln!("warning: failed to save {}: {e}", bks_path.display());
                            }
                        }
                    }
                });
            });

            let guard = shared.lock().unwrap();
            println!("Final score after optimization: {}", guard.total_score());
        }
        Commands::SchedSet { budget_secs } => {
            use std::io::Read as _;
            #[derive(serde::Deserialize)]
            struct SchedReq {
                id: String,
                values: Vec<u64>,
            }
            let mut req = String::new();
            std::io::stdin().read_to_string(&mut req)?;
            let req: SchedReq = serde_json::from_str(&req)?;
            let puz = puzzles
                .iter()
                .find(|p| p.id == req.id)
                .ok_or_else(|| anyhow::anyhow!("unknown puzzle {}", req.id))?
                .clone();
            let mut best: Option<(usize, santa_core::Program)> = None;
            let deadline = std::time::Instant::now()
                + std::time::Duration::from_secs_f64(budget_secs.max(0.1));
            let mut seed = 0x9E37_79B9_7F4A_7C15u64;
            while std::time::Instant::now() < deadline {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                if let Ok(res) = santa_sched::schedule_value_set(&puz, &req.values, 4000, seed) {
                    if best.as_ref().is_none_or(|(n, _)| res.program.len() < *n) {
                        best = Some((res.program.len(), res.program));
                    }
                }
            }
            match best {
                Some((n, prog)) => {
                    santa_core::verify_program(&puz, &prog)?;
                    println!("SCHED OK {} {}", req.id, n);
                    println!("{}", santa_core::format_program_json(&prog));
                }
                None => {
                    println!("SCHED FAIL {}", req.id);
                }
            }
        }
    }
    Ok(())
}
