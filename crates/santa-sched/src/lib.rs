use anyhow::{Result, bail};
use rustc_hash::{FxHashMap, FxHashSet};
use santa_core::{Insn, Op, Program, Puzzle, ValueDag, ValueDerivation, verify_program};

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

    // Map each value to a node index: 0..k are starting values, k..k+n are derivations.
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

    // Track which node currently occupies each register (None = free).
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
        // Free any register whose value was last used BEFORE this step (`last_use < step_1`).
        for r in 0..r_max {
            if let Some(holder) = reg_holder[r] {
                if last_use[holder] < step_1 {
                    reg_holder[r] = None;
                }
            }
        }

        let r_u = node_reg[u].ok_or_else(|| anyhow::anyhow!("operand u evicted too early"))?;
        let r_v = node_reg[v].ok_or_else(|| anyhow::anyhow!("operand v evicted too early"))?;

        // Count live registers across this step + 1 for the new output.
        let live_before = reg_holder.iter().filter(|x| x.is_some()).count();
        // Can we overwrite r_u or r_v in place if this step is its last use?
        let dst_reg = if last_use[u] == step_1 {
            r_u
        } else if last_use[v] == step_1 {
            r_v
        } else if let Some(free_r) = reg_holder.iter().position(|x| x.is_none()) {
            free_r as u8
        } else {
            bail!(
                "register wall exceeded at step {step}: all {r_max} registers are live across step"
            );
        };

        let occ = live_before + 1;
        if occ > peak_registers {
            peak_registers = occ;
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

/// Schedules an unordered set of non-start values `values` into a valid `Program` if possible.
/// Worker 1 (`santa-sched`) will expand this with Sethi-Ullman, Min-Live-Delta topological search,
/// Joint Derivation + Order Simulated Annealing, and Rematerialization to break the 48-register wall.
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

    for i in 0..m {
        let a = all_vals[i];
        for j in i..m {
            let b = all_vals[j];
            for &op in &[Op::Add, Op::Mul] {
                if let Some(c) = op.eval(a, b, limit) {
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
                if let Some(c) = op.eval(hi, lo, limit) {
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
