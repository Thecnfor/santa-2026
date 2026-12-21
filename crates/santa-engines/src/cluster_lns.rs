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

#[derive(Clone)]
struct BeamNode {
    value: u64,
    cost: usize,
    parent: isize,
    action: Vec<ValueDerivation>,
    rank: f64,
}

/// Inverse beam search over additive offsets, quotient/remainder identities and
/// near-product bilinear identities. `available` values are already materialized
/// in the kept tape; `bank` values cost one instruction the first time they are
/// used. The returned plan is ordered from available values toward `target`.
fn bilinear_plan(
    target: u64,
    available: &FxHashSet<u64>,
    bank: &FxHashMap<u64, ValueDerivation>,
    limit: u64,
    max_cost: usize,
    rng: &mut Rng,
) -> Option<Vec<ValueDerivation>> {
    if available.contains(&target) {
        return Some(Vec::new());
    }
    if max_cost == 0 {
        return None;
    }
    let nodes = vec![BeamNode {
        value: target,
        cost: 0,
        parent: -1,
        action: Vec::new(),
        rank: (64 - target.leading_zeros()) as f64 / 9.5,
    }];
    let mut arch = nodes;
    let mut frontier = vec![0usize];
    let mut seen: FxHashMap<u64, usize> = FxHashMap::default();
    seen.insert(target, 0);
    let mut best: Option<(usize, usize, Vec<ValueDerivation>)> = None;
    let mut next = Vec::new();

    for depth in 0..4 {
        next.clear();
        for &ni in &frontier {
            let node = arch[ni].clone();
            if node.cost >= max_cost || best.as_ref().is_some_and(|(c, _, _)| node.cost >= *c) {
                continue;
            }
            let x = node.value;
            let materialize = |steps: &mut Vec<ValueDerivation>, v: u64| {
                if !available.contains(&v) {
                    if let Some(&d) = bank.get(&v) {
                        steps.push(d);
                    }
                }
            };
            let mut push = |child: u64, mut steps: Vec<ValueDerivation>| {
                if child == 0 || child > limit || child == x {
                    return;
                }
                let mut unique = FxHashSet::default();
                steps.retain(|d| !available.contains(&d.out_val) && unique.insert(d.out_val));
                let cost = node.cost + steps.len();
                let cap = best
                    .as_ref()
                    .map_or(max_cost, |(c, _, _)| (*c + 1).min(max_cost));
                if cost > cap {
                    return;
                }
                if available.contains(&child) {
                    if best.as_ref().is_none_or(|(c, _, _)| cost < *c) {
                        best = Some((cost, ni, steps));
                    }
                    return;
                }
                if seen.get(&child).is_some_and(|&c| c <= cost) {
                    return;
                }
                seen.insert(child, cost);
                let noise = (rng.next_u64() % 1024) as f64 * 0.0005;
                let rank = cost as f64 + (64 - child.leading_zeros()) as f64 / 9.5 + noise;
                next.push(BeamNode {
                    value: child,
                    cost,
                    parent: ni as isize,
                    action: steps,
                    rank,
                });
            };

            // Exact one/two-write terminal identities against every kept value.
            for &known in available {
                if x > known {
                    let child = x - known;
                    push(
                        child,
                        vec![ValueDerivation {
                            op: Op::Add,
                            left_val: child,
                            right_val: known,
                            out_val: x,
                        }],
                    );
                }
                if x <= limit - known {
                    let child = x + known;
                    push(
                        child,
                        vec![ValueDerivation {
                            op: Op::Sub,
                            left_val: child,
                            right_val: known,
                            out_val: x,
                        }],
                    );
                }
                if known > x {
                    let child = known - x;
                    push(
                        child,
                        vec![ValueDerivation {
                            op: Op::Sub,
                            left_val: known,
                            right_val: child,
                            out_val: x,
                        }],
                    );
                }
                if known > 1 && x % known == 0 {
                    let child = x / known;
                    push(
                        child,
                        vec![ValueDerivation {
                            op: Op::Mul,
                            left_val: child,
                            right_val: known,
                            out_val: x,
                        }],
                    );
                }
                if known > 1 && x <= limit / known {
                    let child = x * known;
                    push(
                        child,
                        vec![ValueDerivation {
                            op: Op::Div,
                            left_val: child,
                            right_val: known,
                            out_val: x,
                        }],
                    );
                }
                if x > 1 && known % x == 0 {
                    let child = known / x;
                    push(
                        child,
                        vec![ValueDerivation {
                            op: Op::Div,
                            left_val: known,
                            right_val: child,
                            out_val: x,
                        }],
                    );
                }
            }

            // Additive near misses from the one-write bank.
            let mut near: Vec<u64> = bank.keys().copied().collect();
            near.sort_unstable();
            if let Ok(pos) = near.binary_search(&x) {
                for &v in &near[pos.saturating_sub(6)..(pos + 7).min(near.len())] {
                    if v == x {
                        continue;
                    }
                    let mut steps = Vec::new();
                    materialize(&mut steps, v);
                    if v < x {
                        steps.push(ValueDerivation {
                            op: Op::Add,
                            left_val: x - v,
                            right_val: v,
                            out_val: x,
                        });
                        push(x - v, steps);
                    } else {
                        steps.push(ValueDerivation {
                            op: Op::Sub,
                            left_val: v,
                            right_val: v - x,
                            out_val: x,
                        });
                        push(v - x, steps);
                    }
                }
            }

            // Bilinear product-offset and congruence quotient/remainder scan.
            // Half-width factors are the useful region for large 48-register
            // targets; small factors cover exact divisibility and correction.
            let mut factors: Vec<u64> = bank.keys().copied().collect();
            factors.sort_unstable();
            let stride = (factors.len() / 160).max(1);
            for &factor in factors.iter().step_by(stride) {
                if factor < 2 || factor >= x || depth > 2 {
                    continue;
                }
                let q = x / factor;
                let r = x - q * factor;
                if r == 0 && q > 1 {
                    let mut steps: Vec<ValueDerivation> = Vec::new();
                    materialize(&mut steps, factor);
                    materialize(&mut steps, q);
                    steps.push(ValueDerivation {
                        op: Op::Mul,
                        left_val: factor,
                        right_val: q,
                        out_val: x,
                    });
                    push(q, steps);
                    continue;
                }
                for rem in [r, factor - r] {
                    if rem == 0 || rem >= x {
                        continue;
                    }
                    let mut steps = Vec::new();
                    materialize(&mut steps, factor);
                    materialize(&mut steps, rem);
                    let prod = factor * q;
                    steps.push(ValueDerivation {
                        op: Op::Mul,
                        left_val: factor,
                        right_val: q,
                        out_val: prod,
                    });
                    let (op, left, right) = if r == rem {
                        (Op::Add, prod, rem)
                    } else {
                        (Op::Sub, prod + factor, rem)
                    };
                    steps.push(ValueDerivation {
                        op,
                        left_val: left,
                        right_val: right,
                        out_val: x,
                    });
                    push(rem, steps);
                }

                // Nearby cofactor: x = A * B +/- R, with B close to x/A.
                let pos = near.binary_search(&q).ok();
                if let Some(pos) = pos {
                    for &b in &near[pos.saturating_sub(2)..(pos + 3).min(near.len())] {
                        if b < 2 || factor > limit / b {
                            continue;
                        }
                        let prod = factor * b;
                        let diff = x.abs_diff(prod);
                        if diff == 0 {
                            let mut steps = Vec::new();
                            materialize(&mut steps, factor);
                            materialize(&mut steps, b);
                            steps.push(ValueDerivation {
                                op: Op::Mul,
                                left_val: factor,
                                right_val: b,
                                out_val: x,
                            });
                            push(b, steps);
                        } else if diff < x / 2
                            && (available.contains(&diff) || bank.contains_key(&diff))
                        {
                            let mut steps = Vec::new();
                            materialize(&mut steps, factor);
                            materialize(&mut steps, b);
                            materialize(&mut steps, diff);
                            steps.push(ValueDerivation {
                                op: Op::Mul,
                                left_val: factor,
                                right_val: b,
                                out_val: prod,
                            });
                            let (op, left, right) = if prod < x {
                                (Op::Add, prod, diff)
                            } else {
                                (Op::Sub, prod, diff)
                            };
                            steps.push(ValueDerivation {
                                op,
                                left_val: left,
                                right_val: right,
                                out_val: x,
                            });
                            push(diff, steps);
                        }
                    }
                }
            }
        }
        if next.is_empty() || depth == 3 {
            break;
        }
        next.sort_by(|a, b| a.rank.total_cmp(&b.rank));
        frontier.clear();
        let mut layer_seen = FxHashSet::default();
        for node in next.drain(..) {
            if frontier.len() >= 24 {
                break;
            }
            if layer_seen.insert(node.value) {
                let id = arch.len();
                arch.push(node);
                frontier.push(id);
            }
        }
    }

    let (_, mut cur, mut plan) = best?;
    while arch[cur].parent >= 0 {
        plan.extend(arch[cur].action.iter().copied());
        cur = arch[cur].parent as usize;
    }
    let mut emitted = FxHashSet::default();
    plan.retain(|d| !available.contains(&d.out_val) && emitted.insert(d.out_val));
    Some(plan)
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
    let mut available = base_set.clone();
    let mut final_map: FxHashMap<u64, ValueDerivation> = FxHashMap::default();
    for &v in &survivors {
        if let Some(&d) = derivs.map.get(&v) {
            final_map.insert(v, d);
        }
    }
    let freed = exclusive.len();
    let mut pending = open.clone();
    let mut added = 0usize;
    let mut shared: FxHashMap<u64, usize> = FxHashMap::default();
    while !pending.is_empty() && Instant::now() < deadline {
        let reserve = pending.len().saturating_sub(1);
        let budget = freed.saturating_sub(added + reserve).min(7);
        if budget == 0 {
            return None;
        }
        let mut best: Option<(f64, usize, Vec<ValueDerivation>)> = None;
        let mut frequencies: FxHashMap<u64, usize> = FxHashMap::default();
        for (i, &t) in pending.iter().enumerate() {
            let Some(plan) = bilinear_plan(t, &available, &bank, puzzle.value_limit, budget, rng)
            else {
                continue;
            };
            let mut unique = FxHashSet::default();
            for d in &plan {
                if unique.insert(d.out_val) {
                    *frequencies.entry(d.out_val).or_default() += 1;
                }
            }
            let bonus: usize = plan
                .iter()
                .map(|d| shared.get(&d.out_val).copied().unwrap_or(0))
                .sum();
            let score =
                plan.len() as f64 - 0.65 * bonus as f64 + (rng.next_u64() % 128) as f64 * 0.001;
            if best.as_ref().is_none_or(|(s, _, _)| score < *s) {
                best = Some((score, i, plan));
            }
        }
        let Some((_, index, plan)) = best else {
            // Conservative fallback for windows the bilinear beam cannot close.
            let mut calls = 0;
            let Some(plan) = find_plan(
                &available,
                pending[0],
                3,
                puzzle.value_limit,
                deadline,
                &mut calls,
            ) else {
                return None;
            };
            for d in plan {
                available.insert(d.out_val);
                final_map.entry(d.out_val).or_insert(d);
                added += 1;
            }
            pending.remove(0);
            continue;
        };
        let target = pending.remove(index);
        for d in plan {
            if available.insert(d.out_val) {
                added += 1;
            }
            final_map.entry(d.out_val).or_insert(d);
        }
        if !available.contains(&target) {
            return None;
        }
        shared = frequencies;
    }
    if !pending.is_empty() || added > freed {
        return None;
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
