use crate::{CandidateSolution, EngineConfig, OptimizationEngine};
use anyhow::Result;
use rustc_hash::{FxHashMap, FxHashSet};
use santa_core::{
    Op, Program, Puzzle, ValueDag, ValueDerivation, analyze_liveness, verify_program,
};
use santa_sched::{find_all_derivations_in_set, schedule_value_dag};
use std::time::Instant;

type Recipes = FxHashMap<u64, Vec<ValueDerivation>>;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        if n <= 1 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }

    fn shuffle<T>(&mut self, xs: &mut [T]) {
        for i in (1..xs.len()).rev() {
            let j = self.below(i + 1);
            xs.swap(i, j);
        }
    }
}

struct Bridges {
    makers: FxHashMap<u64, ValueDerivation>,
    uses: FxHashMap<u64, FxHashMap<u64, ValueDerivation>>,
    list: Vec<u64>,
}

fn apply_op(op: Op, a: u64, b: u64, limit: u64) -> Option<u64> {
    let f: fn(Op, u64, u64, u64) -> Option<u64> = Op::eval;
    f(op, a, b, limit)
}

fn add_recipe(recipes: &mut Recipes, d: ValueDerivation, starts: &FxHashSet<u64>, limit: u64) {
    if starts.contains(&d.out_val) || d.out_val == d.left_val || d.out_val == d.right_val {
        return;
    }
    if apply_op(d.op, d.left_val, d.right_val, limit) != Some(d.out_val) {
        return;
    }
    let entry = recipes.entry(d.out_val).or_default();
    if entry.len() >= 32 {
        return;
    }
    if entry
        .iter()
        .any(|e| e.op == d.op && e.left_val == d.left_val && e.right_val == d.right_val)
    {
        return;
    }
    entry.push(d);
}

fn valid_lineages(puzzle: &Puzzle, pool: &[Program]) -> Vec<(Program, usize, ValueDag)> {
    let mut out = Vec::new();
    for prog in pool {
        if verify_program(puzzle, prog).is_err() {
            continue;
        }
        let Ok(profile) = analyze_liveness(puzzle, prog) else {
            continue;
        };
        let Ok(dag) = ValueDag::from_program(puzzle, prog) else {
            continue;
        };
        out.push((prog.clone(), profile.peak_registers, dag));
    }
    out
}

/// Values `w` with `t = w op known` or `t = known op w`.
fn inverse_candidates(t: u64, known: u64, limit: u64) -> Vec<(u64, ValueDerivation)> {
    let mut out = Vec::new();
    let mut push = |w: u64, op: Op, left: u64, right: u64| {
        if w == 0 || w > limit || w == t || w == known {
            return;
        }
        if apply_op(op, left, right, limit) == Some(t) {
            out.push((
                w,
                ValueDerivation {
                    op,
                    left_val: left,
                    right_val: right,
                    out_val: t,
                },
            ));
        }
    };

    if t > known {
        push(t - known, Op::Add, t - known, known);
    }
    let sum = (t as u128) + (known as u128);
    if sum <= limit as u128 {
        push(sum as u64, Op::Sub, sum as u64, known);
    }
    if known > t {
        push(known - t, Op::Sub, known, known - t);
    }
    if known != 0 && t % known == 0 {
        push(t / known, Op::Mul, t / known, known);
    }
    let prod = (t as u128) * (known as u128);
    if prod > 0 && prod <= limit as u128 {
        push(prod as u64, Op::Div, prod as u64, known);
    }
    if t != 0 && known % t == 0 {
        push(known / t, Op::Div, known, known / t);
    }
    out
}

fn find_bridges(puzzle: &Puzzle, all_vals: &[u64], u_vals: &[u64], deadline: Instant) -> Bridges {
    let limit = puzzle.value_limit;
    let all_set: FxHashSet<u64> = all_vals.iter().copied().collect();
    let mut makers: FxHashMap<u64, ValueDerivation> = FxHashMap::default();

    for (i, &a) in all_vals.iter().enumerate() {
        if i % 128 == 0 && Instant::now() >= deadline {
            break;
        }
        for &b in all_vals.iter().skip(i) {
            let (hi, lo) = (a.max(b), a.min(b));
            for (op, x, y) in [
                (Op::Add, a, b),
                (Op::Mul, a, b),
                (Op::Sub, hi, lo),
                (Op::Div, hi, lo),
            ] {
                if let Some(w) = apply_op(op, x, y, limit) {
                    if !all_set.contains(&w) {
                        makers.entry(w).or_insert(ValueDerivation {
                            op,
                            left_val: x,
                            right_val: y,
                            out_val: w,
                        });
                    }
                }
            }
        }
        if makers.len() >= 20_000 {
            break;
        }
    }

    let mut uses: FxHashMap<u64, FxHashMap<u64, ValueDerivation>> = FxHashMap::default();
    if Instant::now() < deadline {
        for &c in u_vals {
            for &d in all_vals {
                for (w, deriv) in inverse_candidates(c, d, limit) {
                    if makers.contains_key(&w) {
                        uses.entry(w).or_default().entry(c).or_insert(deriv);
                    }
                }
            }
            if Instant::now() >= deadline {
                break;
            }
        }
    }

    let mut list: Vec<u64> = uses.keys().copied().collect();
    list.sort_by(|a, b| uses[b].len().cmp(&uses[a].len()).then_with(|| a.cmp(b)));
    list.truncate(256);

    Bridges { makers, uses, list }
}

fn build_recipes(
    puzzle: &Puzzle,
    lineages: &[(Program, usize, ValueDag)],
    u_vals: &[u64],
    bridges: &Bridges,
    deadline: Instant,
) -> Recipes {
    let starts: FxHashSet<u64> = puzzle.starting_values.iter().copied().collect();
    let mut recipes: Recipes = FxHashMap::default();

    for (_, _, dag) in lineages {
        for &d in &dag.derivations {
            add_recipe(&mut recipes, d, &starts, puzzle.value_limit);
        }
    }
    for (_, derivs) in
        find_all_derivations_in_set(&puzzle.starting_values, u_vals, puzzle.value_limit)
    {
        for d in derivs {
            if Instant::now() >= deadline {
                return recipes;
            }
            add_recipe(&mut recipes, d, &starts, puzzle.value_limit);
        }
    }
    for &w in &bridges.list {
        if let Some(&d) = bridges.makers.get(&w) {
            add_recipe(&mut recipes, d, &starts, puzzle.value_limit);
        }
        if let Some(uses) = bridges.uses.get(&w) {
            for &d in uses.values() {
                add_recipe(&mut recipes, d, &starts, puzzle.value_limit);
            }
        }
    }
    recipes
}

fn pick_recipe(
    v: u64,
    recipes: &Recipes,
    allowed: &FxHashSet<u64>,
    starts: &FxHashSet<u64>,
    rng: &mut Rng,
) -> Option<ValueDerivation> {
    let mut pool = Vec::new();
    for &d in recipes.get(&v)? {
        if d.left_val == v || d.right_val == v {
            continue;
        }
        if (!starts.contains(&d.left_val) && !allowed.contains(&d.left_val))
            || (!starts.contains(&d.right_val) && !allowed.contains(&d.right_val))
        {
            continue;
        }
        pool.push(d);
        if pool.len() >= 16 {
            break;
        }
    }
    if pool.is_empty() {
        None
    } else {
        Some(pool[rng.below(pool.len().min(8))])
    }
}

fn emit_value(
    v: u64,
    chosen: &FxHashMap<u64, ValueDerivation>,
    starts: &FxHashSet<u64>,
    visiting: &mut FxHashSet<u64>,
    done: &mut FxHashSet<u64>,
    order: &mut Vec<ValueDerivation>,
) -> bool {
    if starts.contains(&v) || done.contains(&v) {
        return true;
    }
    if !visiting.insert(v) {
        return false;
    }
    let Some(&d) = chosen.get(&v) else {
        return false;
    };
    if !emit_value(d.left_val, chosen, starts, visiting, done, order)
        || !emit_value(d.right_val, chosen, starts, visiting, done, order)
    {
        return false;
    }
    visiting.remove(&v);
    done.insert(v);
    order.push(d);
    true
}

/// Derives a minimal acyclic cone for `targets` using only `allowed` intermediates.
fn choose_derivations(
    allowed: &FxHashSet<u64>,
    starts: &FxHashSet<u64>,
    recipes: &Recipes,
    targets: &[u64],
    rng: &mut Rng,
) -> Option<Vec<ValueDerivation>> {
    let mut chosen: FxHashMap<u64, ValueDerivation> = FxHashMap::default();
    let mut stack: Vec<u64> = targets
        .iter()
        .copied()
        .filter(|t| !starts.contains(t))
        .collect();

    while let Some(v) = stack.pop() {
        if starts.contains(&v) || chosen.contains_key(&v) {
            continue;
        }
        if !allowed.contains(&v) {
            return None;
        }
        let d = pick_recipe(v, recipes, allowed, starts, rng)?;
        chosen.insert(v, d);
        stack.push(d.left_val);
        stack.push(d.right_val);
    }

    let mut visiting = FxHashSet::default();
    let mut done = FxHashSet::default();
    let mut order = Vec::new();
    for &t in targets {
        if !emit_value(t, &chosen, starts, &mut visiting, &mut done, &mut order) {
            return None;
        }
    }
    Some(order)
}

/// Cheap live-range proxy: penalize values whose last read is far after creation.
fn derivation_penalty(order: &[ValueDerivation]) -> usize {
    let mut last_use: FxHashMap<u64, usize> = FxHashMap::default();
    for (i, d) in order.iter().enumerate() {
        last_use.insert(d.left_val, i);
        last_use.insert(d.right_val, i);
    }
    order
        .iter()
        .enumerate()
        .map(|(i, d)| {
            last_use
                .get(&d.out_val)
                .copied()
                .unwrap_or(i)
                .saturating_sub(i)
        })
        .filter(|span| *span > 8)
        .sum()
}

/// Scheduler-backed score: length first, then peak pressure and wall-run penalty.
fn rank_program(
    puzzle: &Puzzle,
    derivations: &[ValueDerivation],
) -> Option<(usize, usize, usize, Program)> {
    let dag = ValueDag {
        starts: puzzle.starting_values.clone(),
        targets: puzzle.targets.clone(),
        value_limit: puzzle.value_limit,
        order: derivations.iter().map(|d| d.out_val).collect(),
        derivations: derivations.to_vec(),
    };
    let scheduled = schedule_value_dag(puzzle, &dag).ok()?;
    verify_program(puzzle, &scheduled.program).ok()?;
    let profile = analyze_liveness(puzzle, &scheduled.program).ok()?;
    Some((
        scheduled.program.len(),
        profile.peak_registers,
        profile.longest_run_at_limit,
        scheduled.program,
    ))
}

fn record_candidate(
    puzzle: &Puzzle,
    derivations: &[ValueDerivation],
    base_len: usize,
    base_peak: usize,
    seen: &mut FxHashSet<Program>,
    out: &mut Vec<CandidateSolution>,
) {
    let Some((len, peak, _, program)) = rank_program(puzzle, derivations) else {
        return;
    };
    if !(len < base_len || (len == base_len && peak < base_peak)) {
        return;
    }
    if !seen.insert(program.clone()) {
        return;
    }
    out.push(CandidateSolution {
        puzzle_id: puzzle.id.clone(),
        program,
        peak_registers: peak,
        engine_name: "lineage_recomb",
    });
}

/// Multi-archive randomized priority-banning closure crossover.
///
/// Every value is initially available, including helpers that never coexist in a
/// single lineage. Optional values are banned one at a time in random/support
/// order; a ban is retained only when all targets still have an arithmetic
/// derivation from the remaining values. This crosses *value sets*, not tapes.
fn crossover_once(
    starts: &FxHashSet<u64>,
    targets: &[u64],
    all_vals: &[u64],
    recipes: &Recipes,
    support: &FxHashMap<u64, usize>,
    rng: &mut Rng,
) -> Option<Vec<ValueDerivation>> {
    let initial: FxHashSet<u64> = starts.iter().copied().collect();
    let target_set: FxHashSet<u64> = targets.iter().copied().collect();
    let optional: Vec<u64> = all_vals
        .iter()
        .copied()
        .filter(|v| !initial.contains(v) && !target_set.contains(v))
        .collect();

    let close = |banned: &FxHashSet<u64>, capture: bool| -> Option<FxHashSet<u64>> {
        let mut seen = initial.clone();
        let mut remaining = targets.iter().filter(|t| !initial.contains(*t)).count();
        if remaining == 0 {
            return Some(seen);
        }
        let mut progress = true;
        while progress && remaining > 0 {
            progress = false;
            for &v in all_vals {
                if initial.contains(&v) || seen.contains(&v) || banned.contains(&v) {
                    continue;
                }
                let Some(derivs) = recipes.get(&v) else {
                    continue;
                };
                if derivs.iter().any(|d| {
                    seen.contains(&d.left_val)
                        && seen.contains(&d.right_val)
                        && d.left_val != v
                        && d.right_val != v
                }) {
                    seen.insert(v);
                    if target_set.contains(&v) {
                        remaining -= 1;
                    }
                    progress = true;
                    if remaining == 0 {
                        break;
                    }
                }
            }
        }
        let _ = capture;
        (remaining == 0).then_some(seen)
    };

    for attempt in 0..7 {
        let mut ranking: Vec<(f64, u64)> = optional
            .iter()
            .map(|&v| {
                let mut score = rng.next_u64() as f64 / u64::MAX as f64;
                let supported = support.get(&v).copied().unwrap_or(0) as f64;
                match attempt % 3 {
                    1 => score += 0.22 * supported,
                    2 => score += 0.09 * supported,
                    _ => {}
                }
                (score, v)
            })
            .collect();
        ranking.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut banned = FxHashSet::default();
        for (_, v) in ranking {
            banned.insert(v);
            if close(&banned, false).is_none() {
                banned.remove(&v);
            }
        }
        let Some(allowed) = close(&banned, true) else {
            continue;
        };
        if let Some(order) = choose_derivations(&allowed, starts, recipes, targets, rng) {
            return Some(order);
        }
    }
    None
}

fn hash_id(id: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in id.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Multi-Lineage Pool Hypergraph Crossover & 1-Hop Bridge Finder (`lineage_recomb`).
pub struct LineageRecombEngine;

impl OptimizationEngine for LineageRecombEngine {
    fn name(&self) -> &'static str {
        "lineage_recomb"
    }

    fn optimize(
        &self,
        puzzle: &Puzzle,
        lineage_pool: &[Program],
        config: &EngineConfig,
    ) -> Result<Vec<CandidateSolution>> {
        let deadline = Instant::now() + config.time_budget;
        let lineages = valid_lineages(puzzle, lineage_pool);
        if lineages.is_empty() {
            return Ok(Vec::new());
        }

        let starts: FxHashSet<u64> = puzzle.starting_values.iter().copied().collect();
        let targets = puzzle.targets.clone();
        let target_set: FxHashSet<u64> = targets.iter().copied().collect();
        let (base_program, base_peak, _) = &lineages[0];
        let base_len = base_program.len();

        let mut u_vals: Vec<u64> = lineages
            .iter()
            .flat_map(|(_, _, dag)| dag.order.iter().copied())
            .filter(|v| !starts.contains(v))
            .collect();
        u_vals.sort_unstable();
        u_vals.dedup();

        let mut all_vals = puzzle.starting_values.clone();
        all_vals.extend_from_slice(&u_vals);
        all_vals.sort_unstable();
        all_vals.dedup();

        let bridges = find_bridges(puzzle, &all_vals, &u_vals, deadline);
        let recipes = build_recipes(puzzle, &lineages, &u_vals, &bridges, deadline);
        let mut support: FxHashMap<u64, usize> = FxHashMap::default();
        for (_, _, dag) in &lineages {
            for &v in &dag.order {
                *support.entry(v).or_default() += 1;
            }
        }

        let mut rng = Rng::new(config.seed ^ hash_id(&puzzle.id));
        let mut seen = FxHashSet::default();
        let mut candidates = Vec::new();
        let base_allowed: FxHashSet<u64> = all_vals.iter().copied().collect();
        let mut iteration = 0usize;

        while iteration == 0 || Instant::now() < deadline {
            iteration += 1;
            // Every third move is a full archive crossover instead of another
            // local cone trim. It can combine helpers that never met in one tape.
            if iteration % 3 == 0 {
                if let Some(crossed) =
                    crossover_once(&starts, &targets, &all_vals, &recipes, &support, &mut rng)
                {
                    record_candidate(
                        puzzle,
                        &crossed,
                        base_len,
                        *base_peak,
                        &mut seen,
                        &mut candidates,
                    );
                }
                if candidates.len() >= 8 || Instant::now() >= deadline {
                    break;
                }
                continue;
            }
            let seed = &lineages[rng.below(lineages.len())].2;
            let mut allowed: FxHashSet<u64> = seed.order.iter().copied().collect();
            allowed.extend(starts.iter().copied());
            if iteration > 1 {
                for &v in &u_vals {
                    if rng.below(10) == 0 {
                        allowed.insert(v);
                    }
                }
                for &w in bridges.list.iter().take(64) {
                    if rng.below(3) == 0 {
                        allowed.insert(w);
                    }
                }
            } else {
                allowed = base_allowed.clone();
            }

            let Some(mut current) =
                choose_derivations(&allowed, &starts, &recipes, &targets, &mut rng)
            else {
                continue;
            };
            let mut current_penalty = derivation_penalty(&current);

            let mut removable: Vec<u64> = allowed
                .iter()
                .copied()
                .filter(|v| !starts.contains(v) && !target_set.contains(v))
                .collect();
            rng.shuffle(&mut removable);
            for v in removable {
                if Instant::now() >= deadline {
                    break;
                }
                let mut trial = allowed.clone();
                trial.remove(&v);
                if let Some(next) =
                    choose_derivations(&trial, &starts, &recipes, &targets, &mut rng)
                {
                    let next_penalty = derivation_penalty(&next);
                    if next.len() < current.len()
                        || (next.len() == current.len() && next_penalty < current_penalty)
                    {
                        allowed = trial;
                        current = next;
                        current_penalty = next_penalty;
                    }
                }
            }

            // 2-for-1 collapse: one bridge may replace two lineage intermediates.
            for &w in bridges.list.iter().take(64) {
                if Instant::now() >= deadline || allowed.contains(&w) {
                    continue;
                }
                let mut trial = allowed.clone();
                trial.insert(w);
                let mut trial_current = current.clone();
                let mut trial_penalty = current_penalty;
                let mut drops: Vec<u64> = bridges
                    .uses
                    .get(&w)
                    .map(|u| u.keys().copied().collect())
                    .unwrap_or_default();
                drops.extend(
                    allowed
                        .iter()
                        .copied()
                        .filter(|v| !starts.contains(v) && !target_set.contains(v)),
                );
                drops.sort_unstable();
                drops.dedup();
                rng.shuffle(&mut drops);
                for x in drops {
                    let mut next_allowed = trial.clone();
                    next_allowed.remove(&x);
                    if let Some(next) =
                        choose_derivations(&next_allowed, &starts, &recipes, &targets, &mut rng)
                    {
                        let next_penalty = derivation_penalty(&next);
                        if next.len() < trial_current.len()
                            || (next.len() == trial_current.len() && next_penalty < trial_penalty)
                        {
                            trial = next_allowed;
                            trial_current = next;
                            trial_penalty = next_penalty;
                        }
                    }
                }
                if trial_current.len() < current.len()
                    || (trial_current.len() == current.len() && trial_penalty < current_penalty)
                {
                    allowed = trial;
                    current = trial_current;
                    current_penalty = trial_penalty;
                }
            }

            record_candidate(
                puzzle,
                &current,
                base_len,
                *base_peak,
                &mut seen,
                &mut candidates,
            );
            if candidates.len() >= 8 || Instant::now() >= deadline {
                break;
            }
        }

        candidates.sort_by_key(|c| (c.program.len(), c.peak_registers));
        candidates.dedup_by(|a, b| a.program == b.program);
        candidates.truncate(4);
        Ok(candidates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use santa_core::Insn;
    use std::time::Duration;

    fn puzzle(starts: Vec<u64>, targets: Vec<u64>) -> Puzzle {
        Puzzle {
            id: "test_recomb".to_string(),
            family: "mixed".to_string(),
            starting_values: starts,
            targets,
            value_limit: 1_000_000,
            registers: 48,
        }
    }

    fn config() -> EngineConfig {
        EngineConfig {
            time_budget: Duration::from_millis(400),
            seed: 7,
            accept_lower_peak_equal_len: true,
        }
    }

    #[test]
    fn prunes_dead_values_and_emits_valid_programs() {
        let p = puzzle(vec![2, 3], vec![5, 15]);
        let suboptimal = vec![
            Insn::new(Op::Add, 0, 1, 2),
            Insn::new(Op::Mul, 0, 1, 3),
            Insn::new(Op::Mul, 2, 1, 4),
        ];
        let out = LineageRecombEngine
            .optimize(&p, &[suboptimal], &config())
            .expect("recombination succeeds");
        assert!(!out.is_empty(), "dead value should be pruned");
        assert!(out.iter().any(|c| c.program.len() == 2));
        for c in &out {
            assert!(verify_program(&p, &c.program).is_ok());
            assert!(c.program.len() <= 3);
        }
    }

    #[test]
    fn combines_multiple_lineages_and_ignores_invalid_parent() {
        let p = puzzle(vec![2, 3, 5, 7], vec![30, 42]);
        let first = vec![
            Insn::new(Op::Mul, 0, 2, 4),
            Insn::new(Op::Mul, 4, 1, 5),
            Insn::new(Op::Mul, 0, 3, 6),
            Insn::new(Op::Mul, 6, 1, 7),
        ];
        let better = vec![
            Insn::new(Op::Mul, 0, 1, 4),
            Insn::new(Op::Mul, 4, 2, 5),
            Insn::new(Op::Mul, 4, 3, 6),
        ];
        let invalid = vec![Insn::new(Op::Add, 47, 0, 1)];
        let out = LineageRecombEngine
            .optimize(&p, &[first, better, invalid], &config())
            .expect("recombination succeeds");
        assert!(out.iter().any(|c| c.program.len() == 3));
        for c in &out {
            assert!(verify_program(&p, &c.program).is_ok());
        }
    }
}
