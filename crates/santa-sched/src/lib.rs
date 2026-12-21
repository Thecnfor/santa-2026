use anyhow::{Result, bail};
use rand::{RngExt, SeedableRng, rngs::SmallRng};
use rustc_hash::{FxHashMap, FxHashSet};
use santa_core::{
    Insn, Op, Program, Puzzle, ValueDag, ValueDerivation, analyze_liveness, verify_program,
};
use smallvec::SmallVec;

#[derive(Debug, Clone)]
pub struct ScheduleResult {
    pub program: Program,
    pub peak_registers: usize,
}

/// Schedules a register-agnostic `ValueDag` (whose `derivations` are already in a valid topological order)
/// into at most `puzzle.registers` registers using backward last-use register recycling.
pub fn allocate_registers_for_order(
    puzzle: &Puzzle,
    derivations: &[ValueDerivation],
) -> Result<ScheduleResult> {
    let n = derivations.len();
    let k = puzzle.starting_values.len();
    let r_max = puzzle.registers;
    if k > r_max {
        bail!("puzzle has {k} starting values but only {r_max} registers");
    }

    let mut val_to_idx: FxHashMap<u64, usize> =
        FxHashMap::with_capacity_and_hasher(k + n, Default::default());
    for (i, &v) in puzzle.starting_values.iter().enumerate() {
        val_to_idx.entry(v).or_insert(i);
    }
    for (step, d) in derivations.iter().enumerate() {
        val_to_idx.entry(d.out_val).or_insert(k + step);
    }

    let total_nodes = k + n;
    let mut last_use = vec![0usize; total_nodes];
    let mut step_operands = Vec::with_capacity(n);

    for (step, d) in derivations.iter().enumerate() {
        let Some(&u) = val_to_idx.get(&d.left_val) else {
            bail!("missing left operand {} at step {step}", d.left_val);
        };
        let Some(&v) = val_to_idx.get(&d.right_val) else {
            bail!("missing right operand {} at step {step}", d.right_val);
        };
        if u >= k + step || v >= k + step {
            bail!("non-topological derivation at step {step}");
        }
        last_use[u] = last_use[u].max(step + 1);
        last_use[v] = last_use[v].max(step + 1);
        step_operands.push((d.op, u, v, k + step));
    }

    let mut reg_holder: Vec<Option<usize>> = vec![None; r_max];
    let mut node_reg: Vec<Option<u8>> = vec![None; total_nodes];
    for i in 0..k {
        reg_holder[i] = Some(i);
        node_reg[i] = Some(i as u8);
    }

    let mut prog = Vec::with_capacity(n);
    let mut peak_registers = k;

    for (step, &(op, u, v, out_node)) in step_operands.iter().enumerate() {
        let step_1 = step + 1;
        for r in 0..r_max {
            if let Some(holder) = reg_holder[r] {
                if last_use[holder] < step_1 {
                    reg_holder[r] = None;
                }
            }
        }

        let r_u = node_reg[u].ok_or_else(|| anyhow::anyhow!("operand u evicted too early"))?;
        let r_v = node_reg[v].ok_or_else(|| anyhow::anyhow!("operand v evicted too early"))?;
        let dead_u = last_use[u] == step_1;
        let dead_v = last_use[v] == step_1 && r_v != r_u;
        let dead_count = usize::from(dead_u) + usize::from(dead_v);
        let live_before = reg_holder.iter().filter(|x| x.is_some()).count();

        let dst_reg = if dead_u {
            r_u
        } else if dead_v {
            r_v
        } else if let Some(free_r) = reg_holder.iter().position(|x| x.is_none()) {
            free_r as u8
        } else {
            bail!(
                "register wall exceeded at step {step}: all {r_max} registers are live across step"
            );
        };

        let occ = live_before + 1 - dead_count;
        if occ > peak_registers {
            peak_registers = occ;
        }

        if dead_u && dst_reg != r_u {
            reg_holder[r_u as usize] = None;
        }
        if dead_v && dst_reg != r_v {
            reg_holder[r_v as usize] = None;
        }
        reg_holder[dst_reg as usize] = Some(out_node);
        node_reg[out_node] = Some(dst_reg);
        prog.push(Insn::new(op, r_u, r_v, dst_reg));
    }

    let _ = verify_program(puzzle, &prog)?;
    Ok(ScheduleResult {
        program: prog,
        peak_registers,
    })
}

/// Schedules a register-agnostic `ValueDag` whose derivations are already topological.
pub fn schedule_value_dag(puzzle: &Puzzle, dag: &ValueDag) -> Result<ScheduleResult> {
    allocate_registers_for_order(puzzle, &dag.derivations)
}

/// Enumerates all valid arithmetic derivations `a op b = c` within `starts \cup values`.
pub fn find_all_derivations_in_set(
    starts: &[u64],
    values: &[u64],
    limit: u64,
) -> FxHashMap<u64, Vec<ValueDerivation>> {
    let mut all_vals = Vec::with_capacity(starts.len() + values.len());
    let mut seen = FxHashSet::default();
    for &s in starts {
        if seen.insert(s) {
            all_vals.push(s);
        }
    }
    for &v in values {
        if seen.insert(v) {
            all_vals.push(v);
        }
    }

    let target_set: FxHashSet<u64> = values.iter().copied().collect();
    let mut map: FxHashMap<u64, Vec<ValueDerivation>> = FxHashMap::default();
    let m = all_vals.len();
    let compute: fn(Op, u64, u64, u64) -> Option<u64> = Op::eval;

    for i in 0..m {
        let a = all_vals[i];
        for j in i..m {
            let b = all_vals[j];
            for &op in &[Op::Add, Op::Mul] {
                if let Some(c) = compute(op, a, b, limit) {
                    if target_set.contains(&c) && c != a && c != b {
                        map.entry(c).or_default().push(ValueDerivation {
                            op,
                            left_val: a,
                            right_val: b,
                            out_val: c,
                        });
                    }
                }
            }
            let (hi, lo) = if a >= b { (a, b) } else { (b, a) };
            for &op in &[Op::Sub, Op::Div] {
                if let Some(c) = compute(op, hi, lo, limit) {
                    if target_set.contains(&c) && c != hi && c != lo {
                        map.entry(c).or_default().push(ValueDerivation {
                            op,
                            left_val: hi,
                            right_val: lo,
                            out_val: c,
                        });
                    }
                }
            }
        }
    }
    map
}

struct Rng(SmallRng);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(SmallRng::seed_from_u64(seed))
    }

    fn next_u64(&mut self) -> u64 {
        self.0.random::<u64>()
    }

    fn below(&mut self, n: usize) -> usize {
        let _ = SmallVec::<[usize; 4]>::new();
        (self.next_u64() % n as u64) as usize
    }

    fn next_f64(&mut self) -> f64 {
        self.0.random::<f64>()
    }

    #[cfg(test)]
    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i + 1);
            items.swap(i, j);
        }
    }
}

#[derive(Clone, Copy)]
struct CompiledDerivation {
    op: Op,
    left: usize,
    right: usize,
    out: usize,
}

#[derive(Clone)]
struct State {
    order: Vec<usize>,
    deriv: Vec<usize>,
}

#[derive(Clone, Copy)]
struct Pressure {
    peak: usize,
    steps_at_limit: usize,
    span_sum: usize,
    first_peak_step: usize,
}

impl Pressure {
    fn score(self, registers: usize) -> i128 {
        let over = self.peak.saturating_sub(registers) as i128;
        over * 1_000_000_000_000_000_000
            + self.steps_at_limit as i128 * 1_000_000_000_000
            + self.span_sum as i128
    }
}

struct Problem {
    starts: Vec<u64>,
    values: Vec<u64>,
    registers: usize,
    ops: Vec<Vec<CompiledDerivation>>,
    height: Vec<isize>,
}

impl Problem {
    fn new(puzzle: &Puzzle, values: &[u64]) -> Result<Self> {
        let starts = puzzle.starting_values.clone();
        let k = starts.len();
        if k > puzzle.registers {
            bail!(
                "puzzle has {k} starting values but only {} registers",
                puzzle.registers
            );
        }
        let start_set: FxHashSet<u64> = starts.iter().copied().collect();
        let mut seen = FxHashSet::with_capacity_and_hasher(values.len(), Default::default());
        for &v in values {
            if v == 0 || v > puzzle.value_limit {
                bail!("value {v} is outside 1..={}", puzzle.value_limit);
            }
            if start_set.contains(&v) || !seen.insert(v) {
                bail!("values must be distinct and exclude starting values");
            }
        }
        for &t in &puzzle.targets {
            if !start_set.contains(&t) && !seen.contains(&t) {
                bail!("target {t} is missing from starts and values");
            }
        }

        let mut node_of: FxHashMap<u64, usize> = FxHashMap::default();
        for (i, &v) in starts.iter().enumerate() {
            node_of.entry(v).or_insert(i);
        }
        for (i, &v) in values.iter().enumerate() {
            node_of.entry(v).or_insert(k + i);
        }

        let found = find_all_derivations_in_set(&starts, values, puzzle.value_limit);
        let mut ops = Vec::with_capacity(values.len());
        for (i, &v) in values.iter().enumerate() {
            let source = found
                .get(&v)
                .ok_or_else(|| anyhow::anyhow!("value {v} has no derivation in the set"))?;
            let mut compiled = Vec::with_capacity(source.len());
            for d in source {
                let left = *node_of
                    .get(&d.left_val)
                    .ok_or_else(|| anyhow::anyhow!("unknown operand {}", d.left_val))?;
                let right = *node_of
                    .get(&d.right_val)
                    .ok_or_else(|| anyhow::anyhow!("unknown operand {}", d.right_val))?;
                compiled.push(CompiledDerivation {
                    op: d.op,
                    left,
                    right,
                    out: k + i,
                });
            }
            if compiled.is_empty() {
                bail!("value {v} has no valid derivation");
            }
            ops.push(compiled);
        }

        let height = Self::compute_height(k, &ops);
        Ok(Self {
            starts,
            values: values.to_vec(),
            registers: puzzle.registers,
            ops,
            height,
        })
    }

    fn compute_height(k: usize, ops: &[Vec<CompiledDerivation>]) -> Vec<isize> {
        let mut height = vec![0isize; k + ops.len()];
        for _ in 0..ops.len() {
            let mut changed = false;
            for (i, derivs) in ops.iter().enumerate() {
                let out = k + i;
                for d in derivs {
                    let h = 1 + height[d.left].max(height[d.right]);
                    if h > height[out] {
                        height[out] = h;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        height
    }

    fn available(&self, emitted: &[bool], node: usize) -> bool {
        node < self.starts.len() || emitted[node - self.starts.len()]
    }

    fn unlock_count(&self, emitted: &[bool], vi: usize) -> usize {
        let out = self.starts.len() + vi;
        let mut count = 0;
        for j in 0..self.ops.len() {
            if emitted[j] || j == vi {
                continue;
            }
            for d in &self.ops[j] {
                if d.left != out && d.right != out {
                    continue;
                }
                let other = if d.left == out { d.right } else { d.left };
                if other == out || self.available(emitted, other) {
                    count += 1;
                    break;
                }
            }
        }
        count
    }

    fn greedy(&self, variant: usize, rng: &mut Rng) -> Option<State> {
        let n = self.ops.len();
        let k = self.starts.len();
        let mut state = State {
            order: Vec::with_capacity(n),
            deriv: vec![0; n],
        };
        let mut emitted = vec![false; n];
        let mut pending = vec![0usize; k + n];
        for derivs in &self.ops {
            let mut touched = FxHashSet::default();
            for d in derivs {
                touched.insert(d.left);
                touched.insert(d.right);
            }
            for node in touched {
                pending[node] += 1;
            }
        }

        for _ in 0..n {
            let mut best: Option<(isize, u64, usize, usize)> = None;
            for vi in 0..n {
                if emitted[vi] {
                    continue;
                }
                let unlock = if variant == 2 || variant == 4 || variant == 5 {
                    self.unlock_count(&emitted, vi) as isize
                } else {
                    0
                };
                for (di, &d) in self.ops[vi].iter().enumerate() {
                    if !self.available(&emitted, d.left) || !self.available(&emitted, d.right) {
                        continue;
                    }
                    let freed = usize::from(pending[d.left] <= 1)
                        + usize::from(d.right != d.left && pending[d.right] <= 1);
                    let creates = usize::from(pending[k + vi] > 0);
                    let pressure_cost = creates as i32 - freed as i32;
                    let height = self.height[k + vi];
                    let rem_u = pending[k + vi] as isize;
                    let rank = match variant {
                        0 => pressure_cost as isize * 8 - height,
                        1 => pressure_cost as isize * 3 + height,
                        2 => -(unlock * 2 + height),
                        4 => {
                            // Sethi-Ullman / HyperWalk mode 3 min-live-delta pebbling
                            pressure_cost as isize * 100 + if rem_u == 0 { -60 } else { rem_u * 3 }
                                - unlock * 4
                                + vi as isize / 16
                        }
                        5 => {
                            // Randomized Sethi-Ullman pebbling (mode 4)
                            pressure_cost as isize * 100 + if rem_u == 0 { -60 } else { rem_u * 3 }
                                - unlock * 4
                                + (rng.below(24) as isize)
                        }
                        6 => {
                            // Shortest-span / input-order preserving with pressure tie-break
                            (vi as isize) * 4 + pressure_cost as isize * 12
                        }
                        _ => pressure_cost as isize * 4 + (rng.below(16) as isize),
                    };
                    let tie = if variant == 0 || variant == 1 || variant == 4 || variant == 6 {
                        vi as u64
                    } else {
                        rng.next_u64()
                    };
                    let key = (rank, tie);
                    if best.is_none_or(|(b_rank, b_tie, _, _)| key < (b_rank, b_tie)) {
                        best = Some((rank, tie, vi, di));
                    }
                }
            }
            let Some((_, _, vi, di)) = best else {
                return None;
            };

            state.order.push(vi);
            state.deriv[vi] = di;
            emitted[vi] = true;
            let mut touched = FxHashSet::default();
            for d in &self.ops[vi] {
                touched.insert(d.left);
                touched.insert(d.right);
            }
            for node in touched {
                pending[node] = pending[node].saturating_sub(1);
            }
        }
        Some(state)
    }

    fn positions(&self, state: &State) -> Vec<usize> {
        let mut pos = vec![0; state.order.len()];
        for (t, &vi) in state.order.iter().enumerate() {
            pos[vi] = t;
        }
        pos
    }

    fn last_read(&self, state: &State) -> Vec<usize> {
        let mut last = vec![usize::MAX; self.starts.len() + self.ops.len()];
        for (t, &vi) in state.order.iter().enumerate() {
            let d = self.ops[vi][state.deriv[vi]];
            last[d.left] = last[d.left].max(t);
            last[d.right] = last[d.right].max(t);
        }
        last
    }

    fn pressure(&self, state: &State) -> Pressure {
        let n = state.order.len();
        let k = self.starts.len();
        let last = self.last_read(state);
        let mut die = vec![0usize; n + 1];
        let mut cur = 0usize;
        for node in 0..k {
            if last[node] != usize::MAX {
                cur += 1;
                die[last[node]] += 1;
            }
        }

        let mut peak = 0usize;
        let mut first_peak_step = 0usize;
        let mut steps_at_limit = 0usize;
        for t in 0..n {
            cur -= die[t];
            let need = cur + 1;
            if need > peak {
                peak = need;
                first_peak_step = t;
            }
            if need >= self.registers {
                steps_at_limit += 1;
            }
            let out = k + state.order[t];
            if last[out] != usize::MAX && last[out] > t {
                cur += 1;
                die[last[out]] += 1;
            }
        }

        let pos = self.positions(state);
        let span_sum: usize = last
            .iter()
            .enumerate()
            .filter_map(|(node, &read)| {
                if read == usize::MAX {
                    return None;
                }
                let birth = if node < k {
                    -1isize
                } else {
                    pos[node - k] as isize
                };
                Some(read as isize - birth)
            })
            .map(|span| span as usize)
            .sum();

        Pressure {
            peak,
            steps_at_limit,
            span_sum,
            first_peak_step,
        }
    }

    fn mutate_order(&self, state: &State, rng: &mut Rng) -> Option<State> {
        let n = state.order.len();
        if n < 2 {
            return None;
        }
        let k = self.starts.len();
        let pos = self.positions(state);
        let mut users = vec![Vec::<usize>::new(); n];
        for vi in 0..n {
            let d = self.ops[vi][state.deriv[vi]];
            for operand in [d.left, d.right] {
                if operand >= k {
                    users[operand - k].push(vi);
                }
            }
        }

        let i = rng.below(n);
        let vi = state.order[i];
        let d = self.ops[vi][state.deriv[vi]];
        let mut lo = 0usize;
        let mut hi = n - 1;
        for operand in [d.left, d.right] {
            if operand >= k {
                lo = lo.max(pos[operand - k] + 1);
            }
        }
        for &user in &users[vi] {
            hi = hi.min(pos[user].saturating_sub(1));
        }
        if lo >= hi {
            return None;
        }
        let j = lo + rng.below(hi - lo + 1);
        if j == i {
            return None;
        }
        let mut trial = state.clone();
        trial.order.remove(i);
        trial.order.insert(j, vi);
        Some(trial)
    }

    fn mutate_derivation(&self, state: &State, rng: &mut Rng) -> Option<State> {
        let n = state.order.len();
        if n == 0 {
            return None;
        }
        let vi = rng.below(n);
        if self.ops[vi].len() < 2 {
            return None;
        }
        let pos = self.positions(state);
        let at = pos[vi];
        let current = state.deriv[vi];
        let di = (current + 1 + rng.below(self.ops[vi].len() - 1)) % self.ops[vi].len();
        let d = self.ops[vi][di];
        let k = self.starts.len();
        for operand in [d.left, d.right] {
            if operand >= k && pos[operand - k] >= at {
                return None;
            }
        }
        let mut trial = state.clone();
        trial.deriv[vi] = di;
        Some(trial)
    }

    fn anneal(
        &self,
        registers: usize,
        best: &mut State,
        best_pressure: &mut Pressure,
        max_iters: usize,
        seed: u64,
    ) {
        if best.order.is_empty() || max_iters == 0 {
            return;
        }
        let mut rng = Rng::new(seed ^ 0x5bf0_36a9_e135_29d3);
        let mut cur = best.clone();
        let mut cur_p = *best_pressure;
        for it in 0..max_iters {
            let temp = 4.0 * (1.0 - it as f64 / max_iters as f64) + 0.05;
            let trial = if rng.below(8) == 0 {
                self.mutate_derivation(&cur, &mut rng)
            } else {
                self.mutate_order(&cur, &mut rng)
            };
            let Some(trial) = trial else { continue };
            let p = self.pressure(&trial);
            let delta = p.score(registers) - cur_p.score(registers);
            let accept = delta <= 0 || rng.next_f64() < (-delta as f64 / temp).exp();
            if accept {
                cur = trial;
                cur_p = p;
                if p.score(registers) < best_pressure.score(registers) {
                    *best = cur.clone();
                    *best_pressure = p;
                }
            }
        }
    }

    fn value_of(&self, node: usize) -> u64 {
        if node < self.starts.len() {
            self.starts[node]
        } else {
            self.values[node - self.starts.len()]
        }
    }

    fn derivations_for(&self, state: &State) -> Vec<ValueDerivation> {
        state
            .order
            .iter()
            .map(|&vi| {
                let d = self.ops[vi][state.deriv[vi]];
                ValueDerivation {
                    op: d.op,
                    left_val: self.value_of(d.left),
                    right_val: self.value_of(d.right),
                    out_val: self.value_of(d.out),
                }
            })
            .collect()
    }

    fn finish(&self, puzzle: &Puzzle, state: &State) -> Result<ScheduleResult> {
        let mut result = allocate_registers_for_order(puzzle, &self.derivations_for(state))?;
        result.peak_registers = analyze_liveness(puzzle, &result.program)?.peak_registers;
        Ok(result)
    }

    /// Splits one value alive across the peak in two, recomputing it once after the peak.
    fn try_remat(
        &self,
        puzzle: &Puzzle,
        state: &State,
        pressure: &Pressure,
    ) -> Result<ScheduleResult> {
        let n = self.ops.len();
        let k = self.starts.len();
        let dup_node = k + n;
        let pos = self.positions(state);
        let last = self.last_read(state);
        let peak = pressure.first_peak_step;

        for &vi in &state.order {
            let out = k + vi;
            if pos[vi] > peak || last[out] <= peak {
                continue;
            }
            let first_consumer = state.order.iter().enumerate().find_map(|(t, &cj)| {
                if t <= peak {
                    return None;
                }
                let d = self.ops[cj][state.deriv[cj]];
                (d.left == out || d.right == out).then_some(t)
            });
            let Some(first_consumer) = first_consumer else {
                continue;
            };

            for d in &self.ops[vi] {
                let mut insert_at = 0usize;
                let mut ok = true;
                for operand in [d.left, d.right] {
                    if operand >= k {
                        if last[operand] <= peak {
                            ok = false;
                            break;
                        }
                        insert_at = insert_at.max(pos[operand - k] + 1);
                    }
                }
                if !ok || insert_at <= peak || insert_at >= first_consumer {
                    continue;
                }

                let mut compiled = Vec::with_capacity(n + 1);
                for (t, &cj) in state.order.iter().enumerate() {
                    let mut consumer = self.ops[cj][state.deriv[cj]];
                    if t >= insert_at {
                        if consumer.left == out {
                            consumer.left = dup_node;
                        }
                        if consumer.right == out {
                            consumer.right = dup_node;
                        }
                    }
                    compiled.push(consumer);
                }
                compiled.insert(
                    insert_at,
                    CompiledDerivation {
                        op: d.op,
                        left: d.left,
                        right: d.right,
                        out: dup_node,
                    },
                );

                let derivations: Vec<ValueDerivation> = compiled
                    .iter()
                    .map(|c| ValueDerivation {
                        op: c.op,
                        left_val: if c.left == dup_node {
                            u64::MAX
                        } else {
                            self.value_of(c.left)
                        },
                        right_val: if c.right == dup_node {
                            u64::MAX
                        } else {
                            self.value_of(c.right)
                        },
                        out_val: if c.out == dup_node {
                            u64::MAX
                        } else {
                            self.value_of(c.out)
                        },
                    })
                    .collect();
                if let Ok(mut result) = allocate_registers_for_order(puzzle, &derivations) {
                    result.peak_registers =
                        analyze_liveness(puzzle, &result.program)?.peak_registers;
                    return Ok(result);
                }
            }
        }
        bail!("no one-step rematerialization can remove the register wall")
    }

    /// HyperWalk-style dynamic rematerialization rescue (`emitWithRemat`):
    /// Evicts farthest-next-use rematerializable values when all registers are occupied,
    /// and recomputes them from live parents using at most `max_extra` extra instructions.
    fn emit_with_remat(
        &self,
        puzzle: &Puzzle,
        state: &State,
        max_extra: usize,
    ) -> Result<ScheduleResult> {
        if max_extra == 0 {
            bail!("max_extra is 0");
        }
        let n = state.order.len();
        let k = self.starts.len();
        let r_max = puzzle.registers;
        let total_nodes = k + self.ops.len();

        let mut use_pos: Vec<Vec<usize>> = vec![Vec::new(); total_nodes];
        for (step, &vi) in state.order.iter().enumerate() {
            let d = self.ops[vi][state.deriv[vi]];
            use_pos[d.left].push(step);
            if d.right != d.left {
                use_pos[d.right].push(step);
            }
        }

        let next_use = |node: usize, after_step: usize| -> Option<usize> {
            let u = &use_pos[node];
            let idx = u.partition_point(|&s| s <= after_step);
            u.get(idx).copied()
        };

        let mut reg_of: Vec<Option<u8>> = vec![None; total_nodes];
        let mut occ: Vec<Option<usize>> = vec![None; r_max];
        for (i, &v) in self.starts.iter().enumerate() {
            if let Some(s) = (0..k).find(|&idx| self.starts[idx] == v) {
                if reg_of[s].is_none() && !use_pos[s].is_empty() {
                    reg_of[s] = Some(i as u8);
                    occ[i] = Some(s);
                }
            }
        }

        let find_live_der =
            |node: usize, reg_of: &[Option<u8>], occ: &[Option<usize>]| -> Option<(Op, u8, u8)> {
                if node < k {
                    return None;
                }
                let vi = node - k;
                if self.values[vi] == 1 {
                    if let Some(r) = (0..r_max).find(|&r| occ[r].is_some()) {
                        return Some((Op::Div, r as u8, r as u8));
                    }
                }
                for d in &self.ops[vi] {
                    if let (Some(r1), Some(r2)) = (reg_of[d.left], reg_of[d.right]) {
                        return Some((d.op, r1, r2));
                    }
                }
                None
            };

        let mut prog = Vec::with_capacity(n + max_extra);
        let mut extra = 0usize;

        for (step, &vi) in state.order.iter().enumerate() {
            let d = self.ops[vi][state.deriv[vi]];
            let a = d.left;
            let b = d.right;

            for need in [a, b] {
                if reg_of[need].is_some() {
                    continue;
                }
                extra += 1;
                if extra > max_extra {
                    bail!("exceeded max_extra rematerializations");
                }
                let Some((rop, p1, p2)) = find_live_der(need, &reg_of, &occ) else {
                    bail!("cannot rematerialize evicted operand");
                };
                let dst = if let Some(r) = (0..r_max).find(|&r| occ[r].is_none()) {
                    r as u8
                } else {
                    let mut best_r = None;
                    let mut far = 0usize;
                    for r in 0..r_max {
                        let Some(v) = occ[r] else { continue };
                        if v == a
                            || v == b
                            || Some(v) == occ[p1 as usize]
                            || Some(v) == occ[p2 as usize]
                        {
                            continue;
                        }
                        let Some(nu) = next_use(v, step) else {
                            best_r = Some(r);
                            break;
                        };
                        if nu > far {
                            far = nu;
                            best_r = Some(r);
                        }
                    }
                    let Some(ev_r) = best_r else {
                        bail!("no register available to evict for remat");
                    };
                    if let Some(ev_node) = occ[ev_r] {
                        reg_of[ev_node] = None;
                    }
                    occ[ev_r] = None;
                    ev_r as u8
                };
                prog.push(Insn::new(rop, p1, p2, dst));
                reg_of[need] = Some(dst);
                occ[dst as usize] = Some(need);
            }

            let r1 = reg_of[a].ok_or_else(|| anyhow::anyhow!("missing r1"))?;
            let r2 = reg_of[b].ok_or_else(|| anyhow::anyhow!("missing r2"))?;
            if next_use(a, step).is_none() {
                occ[r1 as usize] = None;
                reg_of[a] = None;
            }
            if b != a && next_use(b, step).is_none() {
                occ[r2 as usize] = None;
                reg_of[b] = None;
            }

            let dst = if let Some(r) = (0..r_max).find(|&r| occ[r].is_none()) {
                r as u8
            } else {
                let mut best_r = None;
                let mut best_score = -1isize;
                for r in 0..r_max {
                    let Some(v) = occ[r] else { continue };
                    let Some(nu) = next_use(v, step) else {
                        best_r = Some(r);
                        break;
                    };
                    let remat_bonus = if find_live_der(v, &reg_of, &occ).is_some() {
                        100_000isize
                    } else {
                        0
                    };
                    let sc = remat_bonus + nu as isize;
                    if sc > best_score {
                        best_score = sc;
                        best_r = Some(r);
                    }
                }
                let Some(ev_r) = best_r else {
                    bail!("no register available to evict at step {step}");
                };
                if let Some(ev_node) = occ[ev_r] {
                    reg_of[ev_node] = None;
                }
                occ[ev_r] = None;
                ev_r as u8
            };

            prog.push(Insn::new(d.op, r1, r2, dst));
            let out_node = k + vi;
            if next_use(out_node, step).is_some() {
                reg_of[out_node] = Some(dst);
                occ[dst as usize] = Some(out_node);
            }
        }

        let _ = verify_program(puzzle, &prog)?;
        let peak_registers = analyze_liveness(puzzle, &prog)?.peak_registers;
        Ok(ScheduleResult {
            program: prog,
            peak_registers,
        })
    }
}

fn best_schedule(
    puzzle: &Puzzle,
    values: &[u64],
    max_iters: usize,
    seed: u64,
) -> Result<(Problem, State, Pressure)> {
    let problem = Problem::new(puzzle, values)?;
    let mut rng = Rng::new(seed);
    let mut best: Option<(State, Pressure)> = None;
    for variant in 0..8 {
        let Some(state) = problem.greedy(variant, &mut rng) else {
            continue;
        };
        let p = problem.pressure(&state);
        if best
            .as_ref()
            .is_none_or(|(_, bp)| p.score(puzzle.registers) < bp.score(puzzle.registers))
        {
            best = Some((state, p));
        }
    }
    let Some((mut state, mut pressure)) = best else {
        bail!("no topological schedule exists for the value set");
    };
    if pressure.peak > puzzle.registers || max_iters > 0 {
        problem.anneal(puzzle.registers, &mut state, &mut pressure, max_iters, seed);
    }
    Ok((problem, state, pressure))
}

/// Schedules an unordered set of distinct non-start values into at most `puzzle.registers`.
pub fn schedule_value_set(
    puzzle: &Puzzle,
    values: &[u64],
    max_iters: usize,
    seed: u64,
) -> Result<ScheduleResult> {
    let (problem, state, _) = best_schedule(puzzle, values, max_iters, seed)?;
    problem.finish(puzzle, &state)
}

/// Re-strips redundant recomputations and reschedules an existing program.
pub fn reoptimize_program_schedule(
    puzzle: &Puzzle,
    prog: &[Insn],
    max_iters: usize,
    seed: u64,
) -> Result<ScheduleResult> {
    let dag = ValueDag::from_program(puzzle, prog)?;
    let original_peak = analyze_liveness(puzzle, prog)?.peak_registers;
    let mut best = ScheduleResult {
        program: prog.to_vec(),
        peak_registers: original_peak,
    };
    if !dag.order.is_empty() {
        if let Ok(candidate) = schedule_value_set(puzzle, &dag.order, max_iters, seed) {
            let better = candidate.program.len() < best.program.len()
                || (candidate.program.len() == best.program.len()
                    && candidate.peak_registers < best.peak_registers);
            if better {
                best = candidate;
            }
        }
    }
    Ok(best)
}

/// Schedules a value set, inserting 1..2 rematerialized instructions if direct scheduling overflows.
pub fn schedule_with_remat(puzzle: &Puzzle, values: &[u64], seed: u64) -> Result<ScheduleResult> {
    let (problem, state, pressure) = best_schedule(puzzle, values, 64, seed)?;
    if pressure.peak <= puzzle.registers {
        return problem.finish(puzzle, &state);
    }
    if let Ok(res) = problem.emit_with_remat(puzzle, &state, 2) {
        return Ok(res);
    }
    if pressure.peak != puzzle.registers + 1 {
        bail!(
            "peak {} is too high for one-step rematerialization (limit {})",
            pressure.peak,
            puzzle.registers
        );
    }
    problem.try_remat(puzzle, &state, &pressure)
}

/// Fast deterministic one-pass pressure estimate for search-engine inner loops.
pub fn estimate_set_pressure(puzzle: &Puzzle, values: &[u64]) -> usize {
    let Ok(problem) = Problem::new(puzzle, values) else {
        return usize::MAX;
    };
    let mut rng = Rng::new(0x243f_6a88_85a3_08d3);
    let Some(state) = problem.greedy(0, &mut rng) else {
        return usize::MAX;
    };
    problem.pressure(&state).peak
}

#[cfg(test)]
mod tests {
    use super::*;
    use santa_core::{load_puzzles, parse_program_json};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn repo_path(rel: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../")
            .join(rel)
    }

    fn bks_program(id: &str) -> Program {
        let text = fs::read_to_string(repo_path("data/bks/best_submission.csv")).unwrap();
        let line = text
            .lines()
            .find(|line| line.starts_with(&format!("{id},")))
            .unwrap_or_else(|| panic!("missing BKS row {id}"));
        let json = line
            .split_once(',')
            .unwrap()
            .1
            .trim_matches('"')
            .replace("\"\"", "\"");
        parse_program_json(&json).unwrap()
    }

    #[test]
    fn schedules_shuffled_unordered_value_set() {
        let puzzle = Puzzle {
            id: "sched_shuffle".into(),
            family: "tiny".into(),
            starting_values: vec![2, 3, 5],
            targets: vec![1, 6, 7, 10, 15, 30],
            value_limit: 64,
            registers: 48,
        };
        let mut values = vec![1, 30, 7, 15, 10, 6];
        Rng::new(0x1234_5678).shuffle(&mut values);

        let result = schedule_value_set(&puzzle, &values, 128, 99).unwrap();
        let profile = analyze_liveness(&puzzle, &result.program).unwrap();
        assert_eq!(result.program.len(), values.len());
        assert_eq!(result.peak_registers, profile.peak_registers);
        assert!(result.peak_registers <= puzzle.registers);
        assert_eq!(
            verify_program(&puzzle, &result.program).unwrap().len(),
            values.len()
        );
        assert!(
            schedule_with_remat(&puzzle, &values, 99)
                .unwrap()
                .peak_registers
                <= puzzle.registers
        );
    }

    #[test]
    fn reoptimizes_real_48_register_bottlenecks() {
        let puzzles = load_puzzles(&repo_path("data/raw/puzzles.csv"), None).unwrap();
        for id in ["scored_0001", "scored_0183", "scored_0129"] {
            let puzzle = puzzles.iter().find(|p| p.id == id).unwrap();
            let original = bks_program(id);
            let before = analyze_liveness(puzzle, &original).unwrap();
            assert!(before.peak_registers <= 48);

            let result = reoptimize_program_schedule(puzzle, &original, 128, 0xc0ffee).unwrap();
            let after = analyze_liveness(puzzle, &result.program).unwrap();
            assert_eq!(result.peak_registers, after.peak_registers);
            assert!(
                after.peak_registers <= 48,
                "{id} peak {}",
                after.peak_registers
            );
            assert!(result.program.len() <= original.len());
            verify_program(puzzle, &result.program).unwrap();
        }
    }

    #[test]
    fn pressure_estimate_is_deterministic() {
        let puzzle = Puzzle {
            id: "sched_estimate".into(),
            family: "tiny".into(),
            starting_values: vec![2, 3],
            targets: vec![5, 6, 15],
            value_limit: 64,
            registers: 48,
        };
        let values = vec![5, 6, 15];
        assert_eq!(
            estimate_set_pressure(&puzzle, &values),
            estimate_set_pressure(&puzzle, &values)
        );
        assert!(estimate_set_pressure(&puzzle, &values) <= 5);
    }
}
