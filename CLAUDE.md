# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project

Kaggle `santa-2026` ("The Elf Calculator") solver: synthesize the shortest valid arithmetic program per puzzle (1,000 scored puzzles, 48 registers, ops `+ - * /`, values `1..=value_limit`, max 4096 instructions). Score = total instructions across all puzzles (lower is better). Current verified BKS: 124,165 (1000/1000 valid); gold target `< 121,935`. See `ARCHITECTURE.md` for the competition/algorithm design and `HANDOFF.md` for current status, tried dead-ends, and next steps (both in Chinese/English; keep them updated when status changes).

## Commands

```bash
# Build (binary: target/release/santa)
cargo build --release

# Full test suite (12 tests currently)
cargo test --release --workspace

# Run a single test
cargo test --release -p santa-sched test_name

# Verify BKS (must pass before any submission)
target/release/santa verify

# Rank bottleneck puzzles
target/release/santa atlas --top 30 [--only-at-wall]

# Optimize in parallel, writing improvements to BKS as they are found
target/release/santa optimize \
  --gap-csv data/meta/target_lengths.csv \
  --budget-secs 8 --threads 12 --limit-puzzles 96 --seed 42
# Useful flags: --engine all|triwalk|recomb|lns, --only id1,id2, --family F,
#               --only-at-wall, --min-len N

# Ingest external verified programs (CSV or JSON) into BKS + lineage pool
target/release/santa ingest path/to/candidates.csv

# Export BKS to HyperWalk pfmt / import R-record improvements
python3 scripts/hyperwalk_io.py export data/raw/puzzles.csv /tmp/all.pfmt \
  --split-dir /tmp/all_pfmt
```

All CLI subcommands accept `--puzzles`, `--families`, `--bks`, `--pool-out` to override default data paths.

## Architecture

Four-crate Rust workspace (edition 2024), strict layering — dependencies flow core → sched → engines → cli:

- **`santa-core`** — referee and persistence. `Op::eval` encodes competition arithmetic rules (strictly positive, `a > b` for `-`, exact `/`, `<= limit`); `verify_program` and `analyze_liveness` (peak registers, steps/run at 48) are the source of truth. `ValueDag` is the register-agnostic IR (distinct values + derivations). `BksVault` owns `best_programs`, `best_peaks`, and the multi-lineage pool; `offer_program` only accepts strictly shorter programs or equal-length with strictly lower peak registers. `load_puzzles` reads `puzzles.csv` and joins family from `families.csv`.
- **`santa-sched`** — turns a register-agnostic value set / `ValueDag` into an executable `Program` within 48 registers. `schedule_value_set` is the main entry point; `find_all_derivations_in_set` enumerates `a op b = c`; `schedule_with_remat` inserts 1–2 rematerializations when direct scheduling overflows; `reoptimize_program_schedule` strips redundant recomputations and reschedules an existing program; `estimate_set_pressure` is a cheap proxy for search inner loops. This crate exists to break the 48-register wall: many shorter value sets are rejected because the naive schedule needs 49–51 registers.
- **`santa-engines`** — three `OptimizationEngine` implementations, all `(Puzzle, lineage_pool) -> Vec<CandidateSolution>` with a time budget and seed:
  - `reg_triwalk` — register-pressure-aware value-set annealer; searches value sets and prefers low-pressure schedules so later `-1` step moves succeed.
  - `lineage_recomb` — crosses value sets from multiple lineages plus 1-hop arithmetic bridges, with randomized priority-banning closure crossover and scheduler-backed ranking.
  - `cluster_lns` — destroys cones of 3–8 targets and reconstructs a shared intermediate layer via inverse beam search (bilinear product-offset/congruence identities).
- **`santa-cli`** (`bin santa`) — loads BKS + lineage pool, selects/sorts puzzles (gap-prioritized via `--gap-csv`), runs `reoptimize_program_schedule` then each engine per puzzle across a Rayon pool, and atomically rewrites the BKS CSV after each improvement. `ingest`/`verify`/`atlas` are the other subcommands.

Key invariant: every engine works on value sets / derivations, and every candidate must pass through `BksVault::offer_program` → `verify_program` + `analyze_liveness` before touching BKS. Never overwrite `data/bks/best_submission.csv` directly from search output.

## Data

- `data/raw/puzzles.csv` — 1000 scored puzzles (`id,starting_values,targets,value_limit,registers`; JSON arrays). `practice_puzzles.csv` (200 rows), `sample_submission.csv` (20 MB) alongside.
- `data/bks/best_submission.csv` — verified BKS (`id,program`; program is JSON array of `[op, src1, src2, dst]`). Tracked in git.
- `data/bks/lineage_pool.json` — persisted per-puzzle pool of up to 32 distinct valid programs (BKS + `max_slack` slack). Tracked in git.
- `data/meta/target_lengths.csv` — `id,target_len,bks_len,gap`; gap = proven remaining gap used for `--gap-csv` prioritization. `families.csv` (`id,fam`), `register_pressure.csv` (precomputed liveness per BKS).
- `scripts/hyperwalk_io.py` — pfmt export and R/V-record import. V-records are candidate value sets, not programs — they must be rebuilt, scheduled, and re-verified before ingest.

## Conventions / gotchas

- Do not repeat previously failed sweeps with the same parameters/inputs/seeds (list in `HANDOFF.md`); change budget, neighborhood, or seed instead.
- `--budget-secs` is split evenly across selected engines per puzzle.
- Improving an equal-length program's register peak is valuable on its own (it can unlock shorter schedules later) and `offer_program` accepts it.
- `data/raw/` contents are downloaded competition data; the repo's real inputs are tracked despite `.gitignore` listing `data/processed/` and `submissions/`.
