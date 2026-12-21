use anyhow::{Context, Result, bail};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

pub const MAX_INSTRUCTIONS: usize = 4096;
pub const DEFAULT_REGISTERS: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
}

impl Op {
    #[inline]
    pub const fn as_char(self) -> char {
        match self {
            Op::Add => '+',
            Op::Sub => '-',
            Op::Mul => '*',
            Op::Div => '/',
        }
    }

    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Op::Add => "+",
            Op::Sub => "-",
            Op::Mul => "*",
            Op::Div => "/",
        }
    }

    #[inline]
    pub fn from_str_op(s: &str) -> Option<Self> {
        match s {
            "+" => Some(Op::Add),
            "-" => Some(Op::Sub),
            "*" => Some(Op::Mul),
            "/" => Some(Op::Div),
            _ => None,
        }
    }

    /// Evaluates `a op b` under competition rules:
    /// result must be strictly positive (`>= 1`), exact for `/`, and `<= limit`.
    #[inline]
    pub const fn eval(self, a: u64, b: u64, limit: u64) -> Option<u64> {
        if a == 0 || b == 0 {
            return None;
        }
        let v = match self {
            Op::Add => match a.checked_add(b) {
                Some(x) => x,
                None => return None,
            },
            Op::Sub => {
                if a <= b {
                    return None;
                }
                a - b
            }
            Op::Mul => {
                let prod = (a as u128) * (b as u128);
                if prod > (limit as u128) {
                    return None;
                }
                prod as u64
            }
            Op::Div => {
                if a % b != 0 {
                    return None;
                }
                a / b
            }
        };
        if v >= 1 && v <= limit { Some(v) } else { None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Insn {
    pub op: Op,
    pub src1: u8,
    pub src2: u8,
    pub dst: u8,
}

impl Insn {
    #[inline]
    pub const fn new(op: Op, src1: u8, src2: u8, dst: u8) -> Self {
        Self {
            op,
            src1,
            src2,
            dst,
        }
    }
}

impl Serialize for Insn {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        (self.op.as_str(), self.src1, self.src2, self.dst).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Insn {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let (op_str, s1, s2, d): (String, u8, u8, u8) = Deserialize::deserialize(deserializer)?;
        let op = Op::from_str_op(&op_str)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid op: {op_str}")))?;
        Ok(Insn::new(op, s1, s2, d))
    }
}

pub type Program = Vec<Insn>;

pub fn parse_program_json(s: &str) -> Result<Program> {
    serde_json::from_str(s).with_context(|| "failed to parse program JSON")
}

pub fn format_program_json(prog: &[Insn]) -> String {
    serde_json::to_string(prog).expect("Insn serialization cannot fail")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Puzzle {
    pub id: String,
    pub family: String,
    pub starting_values: Vec<u64>,
    pub targets: Vec<u64>,
    pub value_limit: u64,
    pub registers: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    TooManyInstructions(usize),
    BadRegister {
        step: usize,
        reg: u8,
        max_regs: usize,
    },
    EmptyRegister {
        step: usize,
        reg: u8,
    },
    InvalidArithmetic {
        step: usize,
        op: Op,
        a: u64,
        b: u64,
        limit: u64,
    },
    MissingTargets {
        count: usize,
        first_missing: u64,
    },
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::TooManyInstructions(n) => write!(f, "program length {n} exceeds 4096"),
            VerifyError::BadRegister {
                step,
                reg,
                max_regs,
            } => {
                write!(
                    f,
                    "step {step}: register {reg} out of bounds (0..{max_regs})"
                )
            }
            VerifyError::EmptyRegister { step, reg } => {
                write!(f, "step {step}: reading empty register {reg}")
            }
            VerifyError::InvalidArithmetic {
                step,
                op,
                a,
                b,
                limit,
            } => {
                write!(
                    f,
                    "step {step}: invalid arithmetic {a} {} {b} (limit {limit})",
                    op.as_char()
                )
            }
            VerifyError::MissingTargets {
                count,
                first_missing,
            } => {
                write!(f, "missing {count} target(s), e.g. {first_missing}")
            }
        }
    }
}

impl std::error::Error for VerifyError {}

/// Exact competition referee. Returns the vector of values produced at each instruction step.
pub fn verify_program(
    puzzle: &Puzzle,
    prog: &[Insn],
) -> std::result::Result<Vec<u64>, VerifyError> {
    if prog.len() > MAX_INSTRUCTIONS {
        return Err(VerifyError::TooManyInstructions(prog.len()));
    }
    let r_limit = puzzle.registers;
    let mut regs = vec![0u64; r_limit];
    let mut seen = FxHashSet::with_capacity_and_hasher(
        puzzle.starting_values.len() + prog.len(),
        Default::default(),
    );
    for (i, &v) in puzzle.starting_values.iter().enumerate() {
        regs[i] = v;
        seen.insert(v);
    }

    let mut step_values = Vec::with_capacity(prog.len());
    for (step, ins) in prog.iter().enumerate() {
        for &r in &[ins.src1, ins.src2, ins.dst] {
            if (r as usize) >= r_limit {
                return Err(VerifyError::BadRegister {
                    step,
                    reg: r,
                    max_regs: r_limit,
                });
            }
        }
        let a = regs[ins.src1 as usize];
        let b = regs[ins.src2 as usize];
        if a == 0 {
            return Err(VerifyError::EmptyRegister {
                step,
                reg: ins.src1,
            });
        }
        if b == 0 {
            return Err(VerifyError::EmptyRegister {
                step,
                reg: ins.src2,
            });
        }
        let Some(v) = ins.op.eval(a, b, puzzle.value_limit) else {
            return Err(VerifyError::InvalidArithmetic {
                step,
                op: ins.op,
                a,
                b,
                limit: puzzle.value_limit,
            });
        };
        regs[ins.dst as usize] = v;
        seen.insert(v);
        step_values.push(v);
    }

    let mut missing_count = 0usize;
    let mut first_missing = 0u64;
    for &t in &puzzle.targets {
        if !seen.contains(&t) {
            if missing_count == 0 {
                first_missing = t;
            }
            missing_count += 1;
        }
    }
    if missing_count > 0 {
        return Err(VerifyError::MissingTargets {
            count: missing_count,
            first_missing,
        });
    }

    Ok(step_values)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LivenessProfile {
    pub instructions: usize,
    pub peak_registers: usize,
    pub first_peak_step: usize,
    pub steps_at_limit: usize,
    pub longest_run_at_limit: usize,
    pub required_by_step: Vec<usize>,
    /// For each step `t` in `0..instructions`, the last step `>= t` that reads the value written at `t`.
    pub last_use_of_step: Vec<usize>,
}

/// Backward liveness analysis matching the Register Wall Atlas definition:
/// At step `t`, occupancy is the number of values already in registers that are still needed at or after `t + 1`,
/// plus 1 for the new value written at step `t`.
pub fn analyze_liveness(
    puzzle: &Puzzle,
    prog: &[Insn],
) -> std::result::Result<LivenessProfile, VerifyError> {
    let _ = verify_program(puzzle, prog)?;
    let n = prog.len();
    if n == 0 {
        return Ok(LivenessProfile {
            instructions: 0,
            peak_registers: 0,
            first_peak_step: 0,
            steps_at_limit: 0,
            longest_run_at_limit: 0,
            required_by_step: Vec::new(),
            last_use_of_step: Vec::new(),
        });
    }

    let r_limit = puzzle.registers;
    // writer_id: -(i+1) for initial starting register i, or t >= 0 for instruction step t
    let mut writer: Vec<Option<isize>> = vec![None; r_limit];
    for i in 0..puzzle.starting_values.len() {
        writer[i] = Some(-(i as isize) - 1);
    }

    let mut last_read: FxHashMap<isize, usize> = FxHashMap::default();
    let mut last_use_of_step = (0..n).collect::<Vec<usize>>();

    for (t, ins) in prog.iter().enumerate() {
        for &r in &[ins.src1, ins.src2] {
            if let Some(w) = writer[r as usize] {
                last_read.insert(w, t);
                if w >= 0 {
                    last_use_of_step[w as usize] = t;
                }
            }
        }
        writer[ins.dst as usize] = Some(t as isize);
    }

    let mut delta = vec![0isize; n + 2];
    for (&w, &l) in &last_read {
        let dfn: isize = if w >= 0 { w } else { -1 };
        if (l as isize) > dfn + 1 {
            delta[(dfn + 1) as usize] += 1;
            delta[l] -= 1;
        }
    }

    let mut required_by_step = Vec::with_capacity(n);
    let mut cur = 0isize;
    let mut peak_registers = 0usize;
    let mut first_peak_step = 0usize;
    let mut steps_at_limit = 0usize;
    let mut longest_run_at_limit = 0usize;
    let mut cur_run = 0usize;

    for t in 0..n {
        cur += delta[t];
        let occ = (cur + 1) as usize;
        required_by_step.push(occ);
        if occ > peak_registers {
            peak_registers = occ;
            first_peak_step = t;
        }
        if occ >= puzzle.registers {
            steps_at_limit += 1;
            cur_run += 1;
            if cur_run > longest_run_at_limit {
                longest_run_at_limit = cur_run;
            }
        } else {
            cur_run = 0;
        }
    }

    Ok(LivenessProfile {
        instructions: n,
        peak_registers,
        first_peak_step,
        steps_at_limit,
        longest_run_at_limit,
        required_by_step,
        last_use_of_step,
    })
}

/// Register-agnostic derivation node in a Value DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ValueDerivation {
    pub op: Op,
    pub left_val: u64,
    pub right_val: u64,
    pub out_val: u64,
}

/// Register-agnostic Value-DAG extracted from a program.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValueDag {
    pub starts: Vec<u64>,
    pub targets: Vec<u64>,
    pub value_limit: u64,
    /// Distinct non-start values in topological creation order.
    pub order: Vec<u64>,
    /// Chosen derivation for each value in `order`.
    pub derivations: Vec<ValueDerivation>,
}

impl ValueDag {
    /// Extracts a register-agnostic ValueDag from a valid program, stripping any dead or duplicate computations.
    pub fn from_program(puzzle: &Puzzle, prog: &[Insn]) -> Result<Self> {
        let _ = verify_program(puzzle, prog)?;
        let mut regs = vec![0u64; puzzle.registers];
        let mut start_set: FxHashSet<u64> = puzzle.starting_values.iter().copied().collect();
        for (i, &v) in puzzle.starting_values.iter().enumerate() {
            regs[i] = v;
        }

        let mut order = Vec::with_capacity(prog.len());
        let mut derivations = Vec::with_capacity(prog.len());
        for ins in prog {
            let a = regs[ins.src1 as usize];
            let b = regs[ins.src2 as usize];
            let v = ins
                .op
                .eval(a, b, puzzle.value_limit)
                .expect("verified program has valid arithmetic");
            regs[ins.dst as usize] = v;
            if start_set.insert(v) {
                order.push(v);
                derivations.push(ValueDerivation {
                    op: ins.op,
                    left_val: a,
                    right_val: b,
                    out_val: v,
                });
            }
        }

        Ok(ValueDag {
            starts: puzzle.starting_values.clone(),
            targets: puzzle.targets.clone(),
            value_limit: puzzle.value_limit,
            order,
            derivations,
        })
    }

    /// Computes Jaccard/overlap fraction of non-start values against another ValueDag.
    pub fn value_overlap(&self, other: &ValueDag) -> f64 {
        if self.order.is_empty() {
            return 1.0;
        }
        let set_b: FxHashSet<u64> = other.order.iter().copied().collect();
        let shared = self.order.iter().filter(|v| set_b.contains(v)).count();
        (shared as f64) / (self.order.len() as f64)
    }
}

/// Loads `puzzles.csv` and merges optional family metadata from `families.csv`.
pub fn load_puzzles(puzzles_csv: &Path, families_csv: Option<&Path>) -> Result<Vec<Puzzle>> {
    let mut fam_map: FxHashMap<String, String> = FxHashMap::default();
    if let Some(fp) = families_csv {
        if fp.exists() {
            let mut rdr = csv::Reader::from_path(fp)?;
            for row in rdr.records() {
                let rec = row?;
                if rec.len() >= 2 {
                    fam_map.insert(rec[0].to_string(), rec[1].to_string());
                }
            }
        }
    }

    let mut rdr = csv::Reader::from_path(puzzles_csv)
        .with_context(|| format!("failed to open {}", puzzles_csv.display()))?;
    let mut out = Vec::with_capacity(1000);
    for row in rdr.records() {
        let rec = row?;
        let id = rec[0].to_string();
        let starting_values: Vec<u64> = serde_json::from_str(&rec[1])?;
        let targets: Vec<u64> = serde_json::from_str(&rec[2])?;
        let value_limit: u64 = rec[3].parse()?;
        let registers: usize = rec
            .get(4)
            .and_then(|s| s.parse().ok())
            .unwrap_or(DEFAULT_REGISTERS);
        let family = fam_map
            .get(&id)
            .cloned()
            .unwrap_or_else(|| infer_family(&starting_values, &targets, value_limit));
        out.push(Puzzle {
            id,
            family,
            starting_values,
            targets,
            value_limit,
            registers,
        });
    }
    Ok(out)
}

pub fn infer_family(starts: &[u64], targets: &[u64], value_limit: u64) -> String {
    if value_limit <= 20 {
        return "tiny".to_string();
    }
    if starts.iter().all(|&x| x >= 100) {
        return "independent".to_string();
    }
    let min_t = targets.iter().copied().min().unwrap_or(0);
    if min_t > 1_000_000 {
        "shared".to_string()
    } else {
        "mixed".to_string()
    }
}

/// Persistent Best-Known Solution (BKS) Vault and Multi-Lineage Pool manager.
pub struct BksVault {
    pub puzzles: BTreeMap<String, Puzzle>,
    pub best_programs: BTreeMap<String, Program>,
    pub best_peaks: BTreeMap<String, usize>,
    /// Up to `max_pool_per_puzzle` diverse valid programs per puzzle.
    pub lineage_pool: BTreeMap<String, Vec<Program>>,
}

impl BksVault {
    pub fn new(puzzles: Vec<Puzzle>) -> Self {
        let mut pmap = BTreeMap::new();
        for p in puzzles {
            pmap.insert(p.id.clone(), p);
        }
        Self {
            puzzles: pmap,
            best_programs: BTreeMap::new(),
            best_peaks: BTreeMap::new(),
            lineage_pool: BTreeMap::new(),
        }
    }

    /// Offers a candidate program for `puzzle_id`.
    /// Accepts it into `best_programs` if it is strictly shorter OR equal length with strictly lower peak register pressure.
    /// Also adds it to `lineage_pool` if its value set is distinct and within `best_len + max_slack`.
    pub fn offer_program(
        &mut self,
        puzzle_id: &str,
        prog: Program,
        max_slack: usize,
    ) -> Result<bool> {
        let Some(puz) = self.puzzles.get(puzzle_id) else {
            bail!("unknown puzzle id: {puzzle_id}");
        };
        let prof = analyze_liveness(puz, &prog)?;
        let len = prog.len();
        let peak = prof.peak_registers;

        let improved = match self.best_programs.get(puzzle_id) {
            None => true,
            Some(cur) => {
                let cur_len = cur.len();
                let cur_peak = self.best_peaks.get(puzzle_id).copied().unwrap_or(48);
                len < cur_len || (len == cur_len && peak < cur_peak)
            }
        };

        if improved {
            self.best_programs
                .insert(puzzle_id.to_string(), prog.clone());
            self.best_peaks.insert(puzzle_id.to_string(), peak);
        }

        let best_len = self
            .best_programs
            .get(puzzle_id)
            .map(|p| p.len())
            .unwrap_or(len);
        if len <= best_len + max_slack {
            let entry = self.lineage_pool.entry(puzzle_id.to_string()).or_default();
            if entry.len() < 32 && !entry.contains(&prog) {
                entry.push(prog);
            }
        }

        Ok(improved)
    }

    pub fn ingest_submission_csv(
        &mut self,
        csv_path: &Path,
        max_slack: usize,
    ) -> Result<(usize, usize)> {
        let mut rdr = csv::ReaderBuilder::new()
            .flexible(true)
            .from_path(csv_path)
            .with_context(|| format!("failed to open CSV {}", csv_path.display()))?;
        let headers = rdr.headers()?.clone();
        let id_idx = headers.iter().position(|h| h == "id").unwrap_or(0);
        let prog_idx = headers
            .iter()
            .position(|h| h == "program")
            .ok_or_else(|| anyhow::anyhow!("no 'program' column in {}", csv_path.display()))?;

        let mut valid = 0usize;
        let mut improved = 0usize;
        for row in rdr.records() {
            let Ok(rec) = row else { continue };
            let Some(id) = rec.get(id_idx) else { continue };
            let Some(p_str) = rec.get(prog_idx) else {
                continue;
            };
            if !self.puzzles.contains_key(id) {
                continue;
            }
            let Ok(prog) = parse_program_json(p_str) else {
                continue;
            };
            if let Ok(imp) = self.offer_program(id, prog, max_slack) {
                valid += 1;
                if imp {
                    improved += 1;
                }
            }
        }
        Ok((valid, improved))
    }

    pub fn ingest_pool_json(
        &mut self,
        json_path: &Path,
        max_slack: usize,
    ) -> Result<(usize, usize)> {
        let file = File::open(json_path)
            .with_context(|| format!("failed to open pool JSON {}", json_path.display()))?;
        let reader = BufReader::new(file);
        let raw: BTreeMap<String, Vec<Program>> = serde_json::from_reader(reader)?;
        let mut valid = 0usize;
        let mut improved = 0usize;
        for (id, progs) in raw {
            if !self.puzzles.contains_key(&id) {
                continue;
            }
            for prog in progs {
                if let Ok(imp) = self.offer_program(&id, prog, max_slack) {
                    valid += 1;
                    if imp {
                        improved += 1;
                    }
                }
            }
        }
        Ok((valid, improved))
    }

    pub fn total_score(&self) -> usize {
        self.best_programs.values().map(|p| p.len()).sum()
    }

    pub fn write_submission_csv(&self, out_path: &Path) -> Result<()> {
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut wtr = csv::Writer::from_path(out_path)?;
        wtr.write_record(["id", "program"])?;
        for id in self.puzzles.keys() {
            let Some(prog) = self.best_programs.get(id) else {
                bail!("missing program for puzzle {id}");
            };
            wtr.write_record([id.as_str(), &format_program_json(prog)])?;
        }
        wtr.flush()?;
        Ok(())
    }

    pub fn write_lineage_pool_json(&self, out_path: &Path) -> Result<()> {
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::create(out_path)?;
        let writer = BufWriter::new(file);
        serde_json::to_writer(writer, &self.lineage_pool)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_op_eval_and_verify() {
        let p = Puzzle {
            id: "test_01".to_string(),
            family: "tiny".to_string(),
            starting_values: vec![2, 3],
            targets: vec![5, 15],
            value_limit: 20,
            registers: 48,
        };
        let prog = vec![Insn::new(Op::Add, 0, 1, 2), Insn::new(Op::Mul, 1, 2, 3)];
        let vals = verify_program(&p, &prog).expect("valid program");
        assert_eq!(vals, vec![5, 15]);
        let prof = analyze_liveness(&p, &prog).expect("liveness");
        assert_eq!(prof.instructions, 2);
        assert!(prof.peak_registers <= 4);
    }
}
