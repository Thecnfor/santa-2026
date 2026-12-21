# Santa 2026 — The Elf Calculator: Rust Solver Architecture

## 1. Competition Objective & Frontier Diagnosis
- **Competition**: Kaggle `santa-2026` (1,000 scored puzzles, 26,902 total targets, 48 registers, ops `+ - * /`, values in `1..=value_limit <= 10^18`, max 4,096 steps/puzzle).
- **Score**: Total instruction count across all 1,000 puzzles (lower is better).
- **Current Public Frontier**: `124,165` instructions.
- **Gold Medal Target**: `< 121,935` instructions (Top 23 of 6,869 teams; #1 `wata` is at `119,366`).
- **Root Cause of the 124,165 Plateau**:
  1. **Small-region local optimality**: Depth-1/2 rewrites and single-cone LNS up to 12 values are certified optimal on the public frontier.
  2. **The 48-Register Wall**: 257 of the 1,000 puzzles (accounting for >55,000 steps, mostly `>= 180` steps) sit at **48/48 live registers** across 40 to 88 consecutive steps. Standard value-set annealers (`triwalk`) and LNS engines search over register-agnostic value sets and only attempt a greedy schedule after finding a shorter value set, causing >95% of valid shorter value sets to be rejected at 49–51 registers.
  3. **Lineage lock-in**: 51% of historical instruction savings (and 77% of `>= 5`-step drops) came from low-overlap new lineages or replacing the shared middle layer across clusters of 4–8 targets simultaneously.

## 2. Deep-Module Architecture (`@improve-codebase-architecture`)

We decouple the system along three strict module seams across four workspace crates:

### `crates/santa-core` (The Referee, Value-DAG/Hypergraph IR, and BKS Vault)
- **`Puzzle`**: Immutable problem definition (`id`, `family`, `starting_values`, `targets`, `value_limit`, `registers = 48`).
- **`Op` & `Insn`**: Compact 4-tuple instruction `["op", src1, src2, dst]` with fast checked arithmetic (`eval_op(op, a, b, limit) -> Option<u64>`).
- **`verify_program` & `analyze_liveness`**:
  - Exact competition referee checking register bounds, positivity (`a > b` for `-`), exact division (`a % b == 0` for `/`), range `1..=value_limit`, and target coverage.
  - Backward live-range analysis computing `LivenessProfile` (`peak_registers`, `steps_at_limit`, `longest_run_at_limit`, `per_step_live`, and per-instruction live spans `[born, last_read]`).
- **`ValueDag`**: Register-agnostic representation of the distinct values computed by a program, their derivations, and their producer-consumer edges.
- **`BksVault`**: Thread-safe / atomic Best-Known Solution ledger (`data/bks/best_submission.csv`) and multi-lineage pool loader (`LineagePool`), guaranteeing monotonic score improvement and instant export to `submission.csv` or `P`/`R` block formats.

### `crates/santa-sched` (48-Register Wall Breaker & Linearizer)
- **Single Responsibility**: Given a `Puzzle` and a register-agnostic `ValueDag` (or an unordered/partially-ordered value set $V$ containing all targets and derivable from `starts`), find a valid topological execution order, derivation choice $(a \circ b = c)$ per value, and register assignment into $\le 48$ registers (optionally inserting at most $k$ rematerialization steps if it unlocks a net shorter program).
- **Algorithms**:
  1. Multi-heuristic topological list scheduler (Sethi-Ullman / min-live-delta / critical-unlock priority).
  2. **Joint Derivation + Order Simulated Annealing (`ScheduleAnnealer`)**: Simultaneously perturbs topological positions AND switches alternative valid derivations $(a \circ b = c)$ inside $V$ to shorten long live ranges bridging the 48-register plateau.
  3. Fast incremental **Live-Range Lower Bound / Pressure Estimator** callable inside inner loops of value-set search.

### `crates/santa-engines` (The Three Offensive Search Engines)
All engines implement the unified `OptimizationEngine` trait and operate over `(Puzzle, &[Program]) -> Vec<Program>`:
1. **`reg_triwalk` (Register-Pressure-Aware Value-Set Hypergraph Annealer)**:
   - Maintains state as a value set $V$ with incremental arithmetic triples ($a+b=c$, $a \cdot b = c$) and pair-candidate tables.
   - **Key Innovation**: Tracks approximate live-range pressure of nodes in $V$ and biases value-drop/swap moves toward eliminating "long-span bridge values" that stay alive across the middle plateau, while using `santa-sched` to schedule equal-length variants with lower peak register pressure (e.g., 48 $\to$ 46) so subsequent $-1$ step moves succeed!
2. **`lineage_recomb` (Multi-Lineage Pool Hypergraph Crossover & Bridge Finder)**:
   - Pools multiple distinct program lineages for the same puzzle (from `data/bks/lineage_pool.json` and equal-length plateau variants) plus 1-hop / 2-hop arithmetic bridges ($w = a \circ b$ that also derives $c = w \circ d$).
   - Runs Hypergraph Steiner / Randomized Cone Recombination + Register-Aware Schedule Repair to synthesize hybrid programs shorter than any parent lineage.
3. **`cluster_lns` (Multi-Target Cluster-Destroy & Shared-Layer Constructor)**:
   - Selects a cluster of $k \in [3, 8]$ targets with overlapping cones or shared high-value structure, strips their exclusive cones, and jointly reconstructs their shared intermediate layer using bidirectional meet-in-the-middle / distance-vector beam search against all surviving values.

### `crates/santa-cli` (Portfolio Runner & Submission Pipeline)
- Subcommands:
  - `ingest`: Scans all CSV/JSON pools, verifies every program against `puzzles.csv`, updates `data/bks/best_submission.csv` and `data/bks/lineage_pool.json`.
  - `verify`: Replays `data/bks/best_submission.csv` and prints score breakdown by family and register pressure.
  - `atlas`: Prints the top bottleneck puzzles ranked by instruction count, family, and register pressure.
  - `optimize`: Runs the multi-engine portfolio in parallel across puzzles via Rayon, committing every strictly shorter (or lower-register-peak equal-length) program to `BksVault` in real time.
