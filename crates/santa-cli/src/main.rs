use anyhow::Result;
use clap::{Parser, Subcommand};
use santa_core::{BksVault, analyze_liveness, load_puzzles};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "santa", about = "Santa 2026 Elf Calculator Solver & Portfolio CLI")]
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
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let puzzles = load_puzzles(&cli.puzzles, Some(&cli.families))?;

    match cli.command {
        Commands::Ingest { inputs, max_slack } => {
            let mut vault = BksVault::new(puzzles);
            if cli.bks.exists() {
                let (v, _) = vault.ingest_submission_csv(&cli.bks, max_slack)?;
                println!("Loaded existing BKS: {v} valid programs, score = {}", vault.total_score());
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
            println!("{:<16} {:>8} {:>12} {:>10} {:>10}", "Family", "Puzzles", "Instructions", "AvgLen", "At48Wall");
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
    }
    Ok(())
}
