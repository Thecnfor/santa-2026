use crate::{CandidateSolution, EngineConfig, OptimizationEngine};
use anyhow::Result;
use rustc_hash::{FxHashMap, FxHashSet};
use santa_core::{
    Insn, LivenessProfile, Op, Program, Puzzle, ValueDag, ValueDerivation, analyze_liveness,
    verify_program,
};
use santa_sched::schedule_value_dag;
use std::time::Instant;

struct DerivSet {
    order: Vec<u64>,
    map: FxHashMap<u64, ValueDerivation>,
}

struct Rebuilt {
    program: Program,
    len: usize,
    peak: usize,
}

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
}

fn apply_op(op: Op, a: u64, b: u64, limit: u64) -> Option<u64> {
    let f: fn(Op, u64, u64, u64) -> Option<u64> = Op::eval;
    f(op, a, b, limit)
}

fn hash_id(id: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in id.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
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

fn extract_derivs(dag: &ValueDag) -> DerivSet {
    DerivSet {
        order: dag.order.clone(),
        map: dag.derivations.iter().map(|d| (d.out_val, *d)).collect(),
    }
}

fn cone(v: u64, derivs: &DerivSet, starts: &FxHashSet<u64>, out: &mut FxHashSet<u64>) {
    if starts.contains(&v) || !out.insert(v) {
        return;
    }
    if let Some(d) = derivs.map.get(&v) {
        cone(d.left_val, derivs, starts, out);
        cone(d.right_val, derivs, starts, out);
    }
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

fn one_step_bank(
    base: &[u64],
    base_set: &FxHashSet<u64>,
    limit: u64,
    cap: usize,
    deadline: Instant,
) -> FxHashMap<u64, ValueDerivation> {
    let mut bank: FxHashMap<u64, ValueDerivation> = FxHashMap::default();
    for (i, &a) in base.iter().enumerate() {
        if i % 64 == 0 && Instant::now() >= deadline {
            break;
        }
        for &b in base.iter().skip(i) {
            let (hi, lo) = (a.max(b), a.min(b));
            for (op, x, y) in [
                (Op::Add, a, b),
                (Op::Mul, a, b),
                (Op::Sub, hi, lo),
                (Op::Div, hi, lo),
            ] {
                if let Some(v) = apply_op(op, x, y, limit) {
                    if !base_set.contains(&v) && v != a && v != b {
                        bank.entry(v).or_insert(ValueDerivation {
                            op,
                            left_val: x,
                            right_val: y,
                            out_val: v,
                        });
                    }
                }
            }
        }
        if bank.len() >= cap {
            break;
        }
    }
    bank
}

/// Inverse BFS: derive `target` from `available` with at most `depth` new writes.
fn find_plan(
    available: &FxHashSet<u64>,
    target: u64,
    depth: usize,
    limit: u64,
    deadline: Instant,
    calls: &mut usize,
) -> Option<Vec<ValueDerivation>> {
    if available.contains(&target) {
        return Some(Vec::new());
    }
    if depth == 0 || *calls >= 4_000 || Instant::now() >= deadline {
        return None;
    }
    *calls += 1;

    let mut candidates: Vec<(u64, ValueDerivation)> = Vec::new();
    for &known in available {
        if Instant::now() >= deadline {
            return None;
        }
        for (w, deriv) in inverse_candidates(target, known, limit) {
            if available.contains(&w) {
                return Some(vec![deriv]);
            }
            candidates.push((w, deriv));
        }
    }
    candidates.sort_unstable_by_key(|(w, _)| *w);
    candidates.dedup_by_key(|(w, _)| *w);
    candidates.truncate(48);

    for (w, deriv) in candidates {
        if let Some(mut plan) = find_plan(available, w, depth - 1, limit, deadline, calls) {
            plan.push(deriv);
            return Some(plan);
        }
    }
    None
}

fn helper_direct(target: u64, helper: u64, base_set: &FxHashSet<u64>, limit: u64) -> bool {
    for &d in base_set {
        for (w, _) in inverse_candidates(target, d, limit) {
            if w == helper {
                return true;
            }
        }
    }
    false
}

fn solve_count(available: &FxHashSet<u64>, opens: &[u64], limit: u64, deadline: Instant) -> usize {
    let mut calls = 0;
    opens
        .iter()
        .filter(|t| find_plan(available, **t, 2, limit, deadline, &mut calls).is_some())
        .count()
}

fn emit_value(
    v: u64,
    final_map: &FxHashMap<u64, ValueDerivation>,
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
    let Some(&d) = final_map.get(&v) else {
        return false;
    };
    if !emit_value(d.left_val, final_map, starts, visiting, done, order)
        || !emit_value(d.right_val, final_map, starts, visiting, done, order)
    {
        return false;
    }
    visiting.remove(&v);
    done.insert(v);
    order.push(d);
    true
}

fn topological(
    final_map: &FxHashMap<u64, ValueDerivation>,
    starts: &FxHashSet<u64>,
    targets: &[u64],
) -> Option<Vec<ValueDerivation>> {
    let mut visiting = FxHashSet::default();
    let mut done = FxHashSet::default();
    let mut order = Vec::new();
    for &t in targets {
        if !emit_value(t, final_map, starts, &mut visiting, &mut done, &mut order) {
            return None;
        }
    }
    Some(order)
}

fn choose_cluster(
    puzzle: &Puzzle,
    prog: &[Insn],
    derivs: &DerivSet,
    profile: &LivenessProfile,
    rng: &mut Rng,
) -> Option<Vec<u64>> {
    let starts: FxHashSet<u64> = puzzle.starting_values.iter().copied().collect();
    let targets: Vec<u64> = puzzle
        .targets
        .iter()
        .copied()
        .filter(|t| !starts.contains(t))
        .collect();
    if targets.len() < 3 {
        return None;
    }

    let mut cones: FxHashMap<u64, FxHashSet<u64>> = FxHashMap::default();
    for &t in &targets {
        let mut c = FxHashSet::default();
        cone(t, derivs, &starts, &mut c);
        cones.insert(t, c);
    }

    let mut consumers: FxHashMap<u64, usize> = FxHashMap::default();
    for d in derivs.map.values() {
        *consumers.entry(d.left_val).or_default() += 1;
        if d.right_val != d.left_val {
            *consumers.entry(d.right_val).or_default() += 1;
        }
    }

    let step_values = verify_program(puzzle, prog).ok()?;
    let peak_step = profile
        .first_peak_step
        .min(step_values.len().saturating_sub(1));
    let peak_val = step_values.get(peak_step).copied().unwrap_or(0);

    let mut seed = targets[rng.below(targets.len())];
    if rng.below(3) == 0 && peak_val != 0 {
        if let Some(t) = targets
            .iter()
            .copied()
            .find(|t| cones[t].contains(&peak_val))
        {
            seed = t;
        }
    }
    if rng.below(4) == 0 {
        let hubs: Vec<u64> = derivs
            .order
            .iter()
            .copied()
            .filter(|v| consumers.get(v).copied().unwrap_or(0) >= 2)
            .collect();
        if !hubs.is_empty() {
            let h = hubs[rng.below(hubs.len())];
            if let Some(t) = targets.iter().copied().find(|t| cones[t].contains(&h)) {
                seed = t;
            }
        }
    }

    let k = (3 + rng.below(6)).min(targets.len());
    let seed_cone = &cones[&seed];
    let mut rest: Vec<(u64, isize)> = Vec::new();
    for &t in &targets {
        if t == seed {
            continue;
        }
        let overlap = cones[&t].intersection(seed_cone).count();
        let near_peak = usize::from(cones[&t].contains(&peak_val));
        rest.push((t, (overlap * 100 + near_peak * 10 + rng.below(16)) as isize));
    }
    rest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut out = vec![seed];
    out.extend(rest.into_iter().take(k - 1).map(|(t, _)| t));
    Some(out)
}

fn rebuild_once(
    puzzle: &Puzzle,
    prog: &[Insn],
    derivs: &DerivSet,
    profile: &LivenessProfile,
    rng: &mut Rng,
    deadline: Instant,
) -> Option<Rebuilt> {
    let cluster = choose_cluster(puzzle, prog, derivs, profile, rng)?;
    let starts: FxHashSet<u64> = puzzle.starting_values.iter().copied().collect();
    let targets: Vec<u64> = puzzle
        .targets
        .iter()
        .copied()
        .filter(|t| !starts.contains(t))
        .collect();

    let mut cones: FxHashMap<u64, FxHashSet<u64>> = FxHashMap::default();
    for &t in &targets {
        let mut c = FxHashSet::default();
        cone(t, derivs, &starts, &mut c);
        cones.insert(t, c);
    }

    let selected: FxHashSet<u64> = cluster
        .iter()
        .flat_map(|t| cones[t].iter().copied())
        .collect();
    let mut keep = FxHashSet::default();
    for &t in &targets {
        if !cluster.contains(&t) {
            keep.extend(cones[&t].iter().copied());
        }
    }
    let exclusive: FxHashSet<u64> = selected.difference(&keep).copied().collect();
    let open: Vec<u64> = cluster
        .iter()
        .copied()
        .filter(|t| exclusive.contains(t))
        .collect();
    if open.is_empty() {
        return None;
    }

    let survivors: Vec<u64> = derivs
        .order
        .iter()
        .copied()
        .filter(|v| !exclusive.contains(v))
        .collect();
    let mut base_set: FxHashSet<u64> = starts.iter().copied().collect();
    base_set.extend(survivors.iter().copied());
    let mut base_vals = puzzle.starting_values.clone();
    base_vals.extend(survivors.iter().copied());
    base_vals.sort_unstable();
    base_vals.dedup();

    let bank = one_step_bank(&base_vals, &base_set, puzzle.value_limit, 8_192, deadline);
    let mut helper_ranks: Vec<(u64, usize, usize)> = Vec::new();
    for (&h, _) in &bank {
        if Instant::now() >= deadline {
            break;
        }
        let mut available = base_set.clone();
        available.insert(h);
        let mut calls = 0;
        let direct = open
            .iter()
            .filter(|t| helper_direct(**t, h, &base_set, puzzle.value_limit))
            .count();
        let later = open
            .iter()
            .filter(|t| {
                find_plan(&available, **t, 2, puzzle.value_limit, deadline, &mut calls).is_some()
            })
            .count();
        helper_ranks.push((h, direct, later));
    }
    helper_ranks.sort_by(|a, b| {
        (b.2 + 2 * b.1)
            .cmp(&(a.2 + 2 * a.1))
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    helper_ranks.truncate(64);

    let mut helpers = Vec::new();
    let mut available = base_set.clone();
    let mut covered = solve_count(&available, &open, puzzle.value_limit, deadline);
    for _ in 0..4 {
        let mut best: Option<(u64, usize)> = None;
        for &(h, _, _) in &helper_ranks {
            if helpers.contains(&h) || Instant::now() >= deadline {
                continue;
            }
            let mut trial = available.clone();
            trial.insert(h);
            let c = solve_count(&trial, &open, puzzle.value_limit, deadline);
            if best.map_or(true, |(bh, bc)| c > bc || (c == bc && h < bh)) {
                best = Some((h, c));
            }
        }
        let Some((h, c)) = best else { break };
        if c <= covered {
            break;
        }
        helpers.push(h);
        available.insert(h);
        covered = c;
    }

    let mut final_map: FxHashMap<u64, ValueDerivation> = FxHashMap::default();
    for &v in &survivors {
        if let Some(&d) = derivs.map.get(&v) {
            final_map.insert(v, d);
        }
    }
    for &h in &helpers {
        if let Some(&d) = bank.get(&h) {
            final_map.insert(h, d);
        }
    }
    for &t in &open {
        if available.contains(&t) {
            continue;
        }
        let mut calls = 0;
        let Some(plan) = find_plan(&available, t, 3, puzzle.value_limit, deadline, &mut calls)
        else {
            return None;
        };
        for d in plan {
            available.insert(d.out_val);
            final_map.entry(d.out_val).or_insert(d);
        }
    }

    let order = topological(&final_map, &starts, &targets)?;
    let dag = ValueDag {
        starts: puzzle.starting_values.clone(),
        targets: puzzle.targets.clone(),
        value_limit: puzzle.value_limit,
        order: order.iter().map(|d| d.out_val).collect(),
        derivations: order,
    };
    let scheduled = schedule_value_dag(puzzle, &dag).ok()?;
    verify_program(puzzle, &scheduled.program).ok()?;
    let profile = analyze_liveness(puzzle, &scheduled.program).ok()?;
    Some(Rebuilt {
        program: scheduled.program,
        len: dag.derivations.len(),
        peak: profile.peak_registers,
    })
}

/// Multi-Target Cluster-Destroy & Shared-Layer Constructor (`cluster_lns`).
pub struct ClusterLnsEngine;

impl OptimizationEngine for ClusterLnsEngine {
    fn name(&self) -> &'static str {
        "cluster_lns"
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

        let (base_program, base_peak, base_dag) = &lineages[0];
        let base_len = base_program.len();
        let mut current = base_program.clone();
        let mut current_peak = *base_peak;
        let mut current_derivs = extract_derivs(base_dag);
        let mut current_profile = analyze_liveness(puzzle, &current)?;
        let mut rng = Rng::new(config.seed ^ hash_id(&puzzle.id) ^ 0x9E37_79B9_7F4A_7C15);
        let mut seen = FxHashSet::default();
        let mut candidates = Vec::new();
        let mut iteration = 0usize;

        while iteration == 0 || Instant::now() < deadline {
            iteration += 1;
            let Some(q) = rebuild_once(
                puzzle,
                &current,
                &current_derivs,
                &current_profile,
                &mut rng,
                deadline,
            ) else {
                continue;
            };

            let better = q.len < current.len() || (q.len == current.len() && q.peak < current_peak);
            let plateau = q.len == current.len() && rng.below(10) < 3;
            if better || plateau {
                let Ok(new_dag) = ValueDag::from_program(puzzle, &q.program) else {
                    continue;
                };
                current = q.program.clone();
                current_peak = q.peak;
                current_derivs = extract_derivs(&new_dag);
                current_profile = analyze_liveness(puzzle, &current)?;
            }

            if q.len < base_len || (q.len == base_len && q.peak < *base_peak) {
                if seen.insert(q.program.clone()) {
                    candidates.push(CandidateSolution {
                        puzzle_id: puzzle.id.clone(),
                        program: q.program,
                        peak_registers: q.peak,
                        engine_name: "cluster_lns",
                    });
                }
            }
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
    use std::time::Duration;

    fn puzzle(starts: Vec<u64>, targets: Vec<u64>) -> Puzzle {
        Puzzle {
            id: "test_lns".to_string(),
            family: "mixed".to_string(),
            starting_values: starts,
            targets,
            value_limit: 1_000_000,
            registers: 48,
        }
    }

    fn config() -> EngineConfig {
        EngineConfig {
            time_budget: Duration::from_millis(500),
            seed: 11,
            accept_lower_peak_equal_len: true,
        }
    }

    #[test]
    fn rebuilds_shared_cluster_and_emits_valid_program() {
        let p = puzzle(vec![2, 3, 5], vec![12, 18, 30]);
        let suboptimal = vec![
            Insn::new(Op::Add, 0, 0, 3),
            Insn::new(Op::Mul, 0, 1, 4),
            Insn::new(Op::Mul, 4, 0, 5),
            Insn::new(Op::Mul, 4, 1, 6),
            Insn::new(Op::Mul, 4, 2, 7),
        ];
        let out = ClusterLnsEngine
            .optimize(&p, &[suboptimal], &config())
            .expect("cluster LNS succeeds");
        assert!(!out.is_empty(), "shared helper should shorten the cluster");
        assert!(out.iter().any(|c| c.program.len() == 4));
        for c in &out {
            assert!(verify_program(&p, &c.program).is_ok());
            assert!(c.program.len() < 5);
        }
    }

    #[test]
    fn ignores_invalid_lineage_and_never_emits_invalid_program() {
        let p = puzzle(vec![2, 3, 5], vec![12, 18, 30]);
        let invalid = vec![Insn::new(Op::Add, 47, 0, 1)];
        let valid = vec![
            Insn::new(Op::Mul, 0, 1, 3),
            Insn::new(Op::Mul, 3, 0, 4),
            Insn::new(Op::Mul, 3, 1, 5),
            Insn::new(Op::Mul, 3, 2, 6),
        ];
        let out = ClusterLnsEngine
            .optimize(&p, &[invalid, valid], &config())
            .expect("cluster LNS succeeds");
        for c in &out {
            assert!(verify_program(&p, &c.program).is_ok());
        }
    }
}
