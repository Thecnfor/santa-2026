use crate::{CandidateSolution, EngineConfig, OptimizationEngine};
use anyhow::Result;
use rand::{RngExt, SeedableRng, rngs::SmallRng};
use santa_core::{
    Op, Program, Puzzle, ValueDag, ValueDerivation, analyze_liveness, verify_program,
};
use santa_sched::{allocate_registers_for_order, find_all_derivations_in_set, schedule_with_remat};
use smallvec::SmallVec;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Rng(SmallRng);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(SmallRng::seed_from_u64(seed))
    }
    fn next(&mut self) -> u64 {
        self.0.random::<u64>()
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn unit(&mut self) -> f64 {
        self.0.random::<f64>()
    }
}

#[derive(Clone, Default)]
struct PairTable {
    counts: rustc_hash::FxHashMap<u64, usize>,
    candidates: Vec<u64>,
    positions: rustc_hash::FxHashMap<u64, usize>,
}
impl PairTable {
    fn new() -> Self {
        Self::default()
    }
    fn add(&mut self, value: u64, amount: i32) {
        let count = self.counts.get(&value).copied().unwrap_or(0) as i32 + amount;
        if count <= 0 {
            self.counts.remove(&value);
        } else {
            self.counts.insert(value, count as usize);
        }
        if count == 2 {
            self.positions.insert(value, self.candidates.len());
            self.candidates.push(value);
        } else if count == 1 {
            if let Some(p) = self.positions.remove(&value) {
                let last = self.candidates.pop().unwrap();
                if p < self.candidates.len() {
                    self.candidates[p] = last;
                    self.positions.insert(last, p);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Triple {
    a: usize,
    b: usize,
    c: usize,
    kind: u8,
    pa: usize,
    pb: usize,
    pc: usize,
    alive: bool,
}
#[derive(Clone)]
struct Node {
    value: u64,
    alive: bool,
    start: bool,
    target: bool,
    inc: Vec<usize>,
    position: f64,
    span: usize,
}

#[derive(Clone)]
struct State {
    nodes: Vec<Node>,
    index: rustc_hash::FxHashMap<u64, usize>,
    triples: Vec<Triple>,
    pairs: PairTable,
    free: Vec<usize>,
    limit: u64,
}
impl State {
    fn new(limit: u64) -> Self {
        Self {
            nodes: Vec::new(),
            index: rustc_hash::FxHashMap::default(),
            triples: Vec::new(),
            pairs: PairTable::new(),
            free: Vec::new(),
            limit,
        }
    }
    fn get(&self, value: u64) -> Option<usize> {
        self.index.get(&value).copied()
    }
    fn alive_values(&self) -> Vec<u64> {
        self.nodes
            .iter()
            .filter(|n| n.alive)
            .map(|n| n.value)
            .collect()
    }
    fn cost(&self) -> usize {
        self.nodes.iter().filter(|n| n.alive && !n.start).count()
    }
    fn insert_node(&mut self, value: u64, start: bool, target: bool, position: f64) -> usize {
        if let Some(i) = self.get(value) {
            return i;
        }
        let i = if let Some(i) = self.free.pop() {
            self.nodes[i] = Node {
                value,
                alive: true,
                start,
                target,
                inc: Vec::new(),
                position,
                span: 0,
            };
            i
        } else {
            let i = self.nodes.len();
            self.nodes.push(Node {
                value,
                alive: true,
                start,
                target,
                inc: Vec::new(),
                position,
                span: 0,
            });
            i
        };
        self.index.insert(value, i);
        i
    }
    fn unlink(&mut self, node: usize, pos: usize) {
        let last = self.nodes[node].inc.pop().unwrap();
        if pos < self.nodes[node].inc.len() {
            self.nodes[node].inc[pos] = last;
            let t = self.triples[last];
            if t.a == node {
                self.triples[last].pa = pos;
            } else if t.b == node {
                self.triples[last].pb = pos;
            } else {
                self.triples[last].pc = pos;
            }
        }
    }
    fn remove_triple(&mut self, t: usize) {
        let x = self.triples[t];
        if !x.alive {
            return;
        }
        self.unlink(x.a, x.pa);
        if x.b != x.a {
            self.unlink(x.b, x.pb);
        }
        self.unlink(x.c, x.pc);
        self.triples[t].alive = false;
    }
    fn add_triple(&mut self, a: usize, b: usize, c: usize, kind: u8) {
        let mut t = Triple {
            a,
            b,
            c,
            kind,
            pa: 0,
            pb: 0,
            pc: 0,
            alive: true,
        };
        t.pa = self.nodes[a].inc.len();
        self.nodes[a].inc.push(self.triples.len());
        if b != a {
            t.pb = self.nodes[b].inc.len();
            self.nodes[b].inc.push(self.triples.len());
        }
        t.pc = self.nodes[c].inc.len();
        self.nodes[c].inc.push(self.triples.len());
        self.triples.push(t);
    }
    fn relations(&self, w: u64) -> Vec<(u64, u64, u64, u8)> {
        let mut out = Vec::new();
        for &y in &self.alive_values() {
            if y <= self.limit - w {
                if let Some(z) = self.get(w + y) {
                    out.push((y, w, self.nodes[z].value, 0));
                }
            }
            if w > y {
                if self.get(w - y).is_some() {
                    out.push((w - y, y, w, 0));
                }
                if y > 1 && w % y == 0 {
                    if self.get(w / y).is_some() {
                        out.push((w / y, y, w, 1));
                    }
                }
            }
            if w > 1 && y > 1 && y <= self.limit / w {
                if let Some(z) = self.get(w * y) {
                    out.push((y, w, self.nodes[z].value, 1));
                }
            }
        }
        if let Some(z) = self.get(w + w) {
            out.push((w, w, self.nodes[z].value, 0));
        }
        if w > 1 && w <= self.limit / w {
            if let Some(z) = self.get(w * w) {
                out.push((w, w, self.nodes[z].value, 1));
            }
        }
        out
    }
    fn pair_results(&self, w: u64) -> Vec<u64> {
        let mut out = Vec::new();
        for &y in &self.alive_values() {
            for v in pair_values(w, y, self.limit) {
                out.push(v);
            }
        }
        if w % 2 == 0 {
            out.push(w / 2);
        }
        let mut r = (w as f64).sqrt() as u64;
        while r * r > w {
            r -= 1;
        }
        while (r + 1) * (r + 1) <= w {
            r += 1;
        }
        if r > 1 && r * r == w {
            out.push(r);
        }
        out
    }
    fn insert(&mut self, value: u64, target: bool, position: f64) -> Option<usize> {
        if self.get(value).is_some() || value == 0 || value > self.limit {
            return None;
        }
        let relations = self.relations(value);
        let i = self.insert_node(value, false, target, position);
        for (a, b, c, kind) in relations {
            let a = self.get(a).unwrap();
            let b = self.get(b).unwrap();
            let c = self.get(c).unwrap();
            self.add_triple(a, b, c, kind);
        }
        for r in self.pair_results(value) {
            self.pairs.add(r, 1);
        }
        Some(i)
    }
    fn remove(&mut self, i: usize) {
        if !self.nodes[i].alive {
            return;
        }
        for r in self.pair_results(self.nodes[i].value) {
            self.pairs.add(r, -1);
        }
        while let Some(&t) = self.nodes[i].inc.last() {
            self.remove_triple(t);
        }
        self.index.remove(&self.nodes[i].value);
        self.nodes[i].alive = false;
        self.free.push(i);
    }
    fn load(&mut self, puzzle: &Puzzle, order: &[u64], positions: &[f64]) {
        *self = Self::new(puzzle.value_limit);
        for &s in &puzzle.starting_values {
            self.insert_node(s, true, false, -1e9);
        }
        for &t in &puzzle.targets {
            if let Some(i) = self.get(t) {
                self.nodes[i].target = true;
            }
        }
        for (p, &v) in order.iter().enumerate() {
            let target = puzzle.targets.contains(&v);
            if self.get(v).is_none() {
                self.insert(v, target, positions.get(p).copied().unwrap_or(p as f64));
            }
            if let Some(i) = self.get(v) {
                self.nodes[i].target |= target;
            }
        }
        for i in 0..self.nodes.len() {
            if !self.nodes[i].alive || self.nodes[i].start {
                continue;
            }
            let incident = self.nodes[i].inc.clone();
            let mut spans = Vec::new();
            for &t in &incident {
                let tr = self.triples[t];
                if tr.c == i {
                    let lo = self.nodes[tr.a].position.min(self.nodes[tr.b].position);
                    let hi = self.nodes[tr.c].position;
                    if hi >= lo {
                        spans.push((tr.a, (hi - lo) as usize));
                    }
                }
            }
            for (a, span) in spans {
                self.nodes[a].span = self.nodes[a].span.max(span);
            }
        }
    }
    fn priority(&self, i: usize, mode: usize, step: usize) -> f64 {
        let n = &self.nodes[i];
        let degree = n.inc.len() as f64;
        match mode % 4 {
            0 => n.position + degree * 0.01,
            1 => -degree + n.position * 1e-6,
            2 => n.span as f64 + n.position * 1e-6,
            _ => n.position * 0.5 + degree * 2.0 + step as f64 * 1e-6,
        }
    }
    /// Guided triple closure, with four deterministic/randomized list priorities.
    fn closure_order(&self, rng: &mut Rng, mode: usize) -> Option<(Vec<usize>, Vec<usize>)> {
        let count = self.nodes.iter().filter(|n| n.alive).count();
        let mut seen = vec![false; self.nodes.len()];
        let mut support = vec![usize::MAX; self.nodes.len()];
        let mut ready = BinaryHeap::new();
        let mut done = 0;
        for (i, n) in self.nodes.iter().enumerate() {
            if n.alive && (n.start || n.value == 1) {
                seen[i] = true;
                done += 1;
            }
        }
        let mut push_ready =
            |state: &State,
             v: usize,
             seen: &[bool],
             ready: &mut BinaryHeap<(Reverse<u64>, Reverse<usize>, usize, usize)>| {
                for &t in &state.nodes[v].inc {
                    let tr = state.triples[t];
                    let out = if tr.a == tr.b {
                        if tr.a == v {
                            Some(tr.c)
                        } else if tr.c == v && seen[tr.a] {
                            Some(tr.c)
                        } else {
                            None
                        }
                    } else if tr.a == v && seen[tr.b] && !seen[tr.c] {
                        Some(tr.c)
                    } else if tr.b == v && seen[tr.a] && !seen[tr.c] {
                        Some(tr.c)
                    } else if tr.c == v && seen[tr.a] && !seen[tr.b] {
                        Some(tr.b)
                    } else if tr.c == v && seen[tr.b] && !seen[tr.a] {
                        Some(tr.a)
                    } else {
                        None
                    };
                    if let Some(out) = out {
                        if state.nodes[out].alive {
                            let jitter = rng.below(1024) as u64;
                            let key = (state.priority(out, mode, 0) + jitter as f64 * 1e-9) as u64;
                            ready.push((Reverse(key), Reverse(jitter as usize), out, t));
                        }
                    }
                }
            };
        for (i, _) in self.nodes.iter().enumerate() {
            if seen[i] {
                push_ready(self, i, &seen, &mut ready);
            }
        }
        let mut order = Vec::new();
        while let Some((_, _, i, t)) = ready.pop() {
            if seen[i] {
                continue;
            }
            seen[i] = true;
            support[i] = t;
            order.push(i);
            done += 1;
            push_ready(self, i, &seen, &mut ready);
        }
        if done == count {
            Some((order, support))
        } else {
            None
        }
    }
    fn closure_without(&self, removed: usize) -> bool {
        let mut seen = vec![false; self.nodes.len()];
        let mut stack = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            if n.alive && i != removed && (n.start || n.value == 1) {
                seen[i] = true;
                stack.push(i);
            }
        }
        while let Some(v) = stack.pop() {
            for &t in &self.nodes[v].inc {
                let tr = self.triples[t];
                let out = if tr.a == tr.b {
                    if tr.a == v { Some(tr.c) } else { None }
                } else if tr.a == v && seen[tr.b] {
                    Some(tr.c)
                } else if tr.b == v && seen[tr.a] {
                    Some(tr.c)
                } else if tr.c == v && seen[tr.a] {
                    Some(tr.b)
                } else if tr.c == v && seen[tr.b] {
                    Some(tr.a)
                } else {
                    None
                };
                if let Some(out) = out {
                    if out != removed && self.nodes[out].alive && !seen[out] {
                        seen[out] = true;
                        stack.push(out);
                    }
                }
            }
        }
        self.nodes
            .iter()
            .enumerate()
            .all(|(i, n)| !n.alive || i == removed || seen[i])
    }
    fn drop_if_possible(&mut self, i: usize) -> bool {
        if !self.nodes[i].alive
            || self.nodes[i].start
            || self.nodes[i].target
            || self.nodes[i].value == 1
        {
            return false;
        }
        if !self.closure_without(i) {
            return false;
        }
        self.remove(i);
        true
    }
    fn prune_targets(&mut self) -> usize {
        let mut closure = None;
        for mode in 0..6 {
            closure = self.closure_order(&mut Rng::new(1), mode);
            if closure.is_some() {
                break;
            }
        }
        let Some((order, support)) = closure else {
            return 0;
        };
        let mut needed = vec![false; self.nodes.len()];
        let mut stack = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            if n.alive && n.target {
                needed[i] = true;
                stack.push(i);
            }
        }
        while let Some(i) = stack.pop() {
            let t = support[i];
            if t == usize::MAX {
                continue;
            }
            for p in [self.triples[t].a, self.triples[t].b, self.triples[t].c] {
                if p != i && self.nodes[p].alive && !needed[p] {
                    needed[p] = true;
                    stack.push(p);
                }
            }
        }
        let mut removed = 0;
        // Reverse topological order makes dead cone values safe to remove without rechecking.
        for i in order.into_iter().rev() {
            if !needed[i] {
                self.remove(i);
                removed += 1;
            }
        }
        removed
    }
    fn prune_redundant(&mut self, rng: &mut Rng) -> usize {
        let mut removed = 0;
        loop {
            let candidates: Vec<_> = self
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.alive && !n.start && !n.target && n.value != 1)
                .map(|(i, _)| i)
                .collect();
            if candidates.is_empty() {
                break;
            }
            let mut ranked: Vec<_> = candidates
                .into_iter()
                .map(|i| (i, Reverse(self.nodes[i].span), rng.below(4)))
                .collect();
            ranked.sort_by_key(|&(i, span, jitter)| (span, i, jitter));
            let candidates: Vec<_> = ranked.into_iter().map(|(i, _, _)| i).collect();
            let mut changed = false;
            for i in candidates {
                if self.drop_if_possible(i) {
                    removed += 1;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        removed
    }
    fn schedule(&self, puzzle: &Puzzle, rng: &mut Rng, tries: usize) -> Option<(Program, usize)> {
        let mut best: Option<(Program, usize)> = None;
        let values: Vec<u64> = self
            .nodes
            .iter()
            .filter(|n| n.alive && !n.start)
            .map(|n| n.value)
            .collect();
        for attempt in 0..tries.max(8) {
            let mode = match attempt {
                0 => 3,
                1 => 0,
                2 => 1,
                3 => 6,
                4 => 5,
                _ => 2 + (attempt % 3),
            };
            let Some((order, support)) = self.closure_order(rng, mode) else {
                continue;
            };
            let mut derivations = Vec::with_capacity(order.len());
            let mut valid = true;
            for &i in &order {
                let t = support[i];
                if t == usize::MAX {
                    valid = false;
                    break;
                }
                let tr = self.triples[t];
                let (op, a, b) = if tr.c == i {
                    (
                        if tr.kind == 0 { Op::Add } else { Op::Mul },
                        self.nodes[tr.a].value,
                        self.nodes[tr.b].value,
                    )
                } else {
                    let other = if tr.a == i { tr.b } else { tr.a };
                    if tr.kind == 0 {
                        (Op::Sub, self.nodes[tr.c].value, self.nodes[other].value)
                    } else {
                        (Op::Div, self.nodes[tr.c].value, self.nodes[other].value)
                    }
                };
                derivations.push(ValueDerivation {
                    op,
                    left_val: a,
                    right_val: b,
                    out_val: self.nodes[i].value,
                });
            }
            if !valid {
                continue;
            }
            let Ok(result) = allocate_registers_for_order(puzzle, &derivations) else {
                continue;
            };
            let Ok(profile) = analyze_liveness(puzzle, &result.program) else {
                continue;
            };
            if result.program.len() != derivations.len()
                || profile.peak_registers > puzzle.registers
            {
                continue;
            }
            if best
                .as_ref()
                .is_none_or(|(_, peak)| profile.peak_registers < *peak)
            {
                best = Some((result.program, profile.peak_registers));
            }
        }
        if let Ok(res) = schedule_with_remat(puzzle, &values, rng.next()) {
            if res.peak_registers <= puzzle.registers
                && best.as_ref().is_none_or(|(p, peak)| {
                    res.program.len() < p.len()
                        || (res.program.len() == p.len() && res.peak_registers < *peak)
                })
            {
                best = Some((res.program, res.peak_registers));
            }
        }
        best
    }
}

fn pair_values(a: u64, b: u64, limit: u64) -> SmallVec<[u64; 4]> {
    let mut out = SmallVec::<[u64; 4]>::new();
    if let Some(v) = Op::Add.eval(a, b, limit) {
        out.push(v);
    }
    if let Some(v) = Op::Mul.eval(a, b, limit) {
        out.push(v);
    }
    let (hi, lo) = if a >= b { (a, b) } else { (b, a) };
    if let Some(v) = Op::Sub.eval(hi, lo, limit) {
        out.push(v);
    }
    if let Some(v) = Op::Div.eval(hi, lo, limit) {
        out.push(v);
    }
    out
}
fn inverse_pairs(target: u64, a: u64, limit: u64) -> Vec<(Op, u64)> {
    let mut out = Vec::new();
    if target > a {
        out.push((Op::Add, target - a));
    }
    if a > target {
        out.push((Op::Sub, a - target));
    }
    if target <= limit - a {
        out.push((Op::Sub, target + a));
    }
    if a > 1 {
        if target % a == 0 {
            out.push((Op::Mul, target / a));
        }
        if target <= limit / a {
            out.push((Op::Div, target * a));
        }
        if a > target && a % target == 0 {
            out.push((Op::Div, a / target));
        }
    }
    out
}

impl State {
    /// Candidate one-write values participating in at least two distinct
    /// arithmetic identities with the live set (including unary 2x and x*x).
    fn exchange_helpers(&self) -> Vec<(u64, usize)> {
        let values = self.alive_values();
        let mut counts: rustc_hash::FxHashMap<u64, usize> = rustc_hash::FxHashMap::default();
        let mut checks = 0usize;
        'pairs: for (i, &a) in values.iter().enumerate() {
            for &b in values.iter().take(i + 1) {
                for v in pair_values(a, b, self.limit) {
                    if v != 0 && v != a && v != b && self.get(v).is_none() {
                        *counts.entry(v).or_default() += 1;
                    }
                }
                checks += 1;
                if checks >= 30_000 {
                    break 'pairs;
                }
            }
        }
        for &v in &values {
            if v % 2 == 0 && self.get(v / 2).is_none() {
                *counts.entry(v / 2).or_default() += 1;
            }
            let mut r = (v as f64).sqrt() as u64;
            while (r + 1) * (r + 1) <= v {
                r += 1;
            }
            while r * r > v {
                r -= 1;
            }
            if r > 1 && r * r == v && self.get(r).is_none() {
                *counts.entry(r).or_default() += 1;
            }
        }
        let mut out: Vec<_> = counts
            .into_iter()
            .filter(|(_, count)| *count >= 2)
            .collect();
        out.sort_by_key(|&(v, count)| (Reverse(count), v));
        out.truncate(160);
        out
    }

    /// Bitset-knockout equivalent: introduce a relation-rich helper and remove
    /// one or two old values when their dependency cones can be retired.
    fn knockout(&mut self, rng: &mut Rng) -> bool {
        let before = self.cost();
        let mut helpers = self.exchange_helpers();
        if helpers.len() > 32 {
            let start = rng.below(helpers.len());
            helpers.rotate_left(start);
            helpers.truncate(32);
        }
        for (h, _) in helpers {
            let snapshot = self.clone();
            let Some(added) = self.insert(h, false, rng.unit()) else {
                continue;
            };
            let mut ranked: Vec<_> = self
                .nodes
                .iter()
                .enumerate()
                .filter(|(i, n)| *i != added && n.alive && !n.start && !n.target && n.value != 1)
                .map(|(i, _)| {
                    (
                        i,
                        Reverse(self.nodes[i].span),
                        Reverse(self.nodes[i].inc.len()),
                        rng.below(8),
                    )
                })
                .collect();
            ranked.sort_by_key(|&(i, span, degree, jitter)| (span, degree, i, jitter));
            let mut first = None;
            for &(i, _, _, _) in &ranked {
                if self.drop_if_possible(i) {
                    first = Some(i);
                    break;
                }
            }
            if let Some(first) = first {
                // One-for-one is neutral, so keep looking for a second drop.
                for &(i, _, _, _) in &ranked {
                    if i != first && self.drop_if_possible(i) {
                        break;
                    }
                }
            }
            self.prune_redundant(rng);
            if self.cost() < before {
                return true;
            }
            *self = snapshot;
        }
        false
    }

    /// Four-target OwnerMask scoped priority-banning closure (quartet move).
    /// New helpers are allowed to participate in two identities before entering
    /// any feasible tape; this is the key difference from local cone trimming.
    fn quartet_rebuild(&mut self, puzzle: &Puzzle, rng: &mut Rng) -> bool {
        let before = self.cost();
        let Some((order, support)) = self.closure_order(rng, 0) else {
            return false;
        };
        let targets: Vec<usize> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.alive && n.target)
            .map(|(i, _)| i)
            .collect();
        if targets.len() < 4 {
            return false;
        }
        let mut owners = vec![0u64; self.nodes.len()];
        for (ti, &target) in targets.iter().take(64).enumerate() {
            let mut stack = vec![target];
            while let Some(v) = stack.pop() {
                if owners[v] & (1u64 << ti) != 0 {
                    continue;
                }
                owners[v] |= 1u64 << ti;
                let t = support[v];
                if t != usize::MAX {
                    for p in [self.triples[t].a, self.triples[t].b, self.triples[t].c] {
                        if p != v && self.nodes[p].alive {
                            stack.push(p);
                        }
                    }
                }
            }
        }
        let _ = order;
        let mut values = self.alive_values();
        let live: rustc_hash::FxHashSet<u64> = values.iter().copied().collect();
        for (h, _) in self.exchange_helpers() {
            if !live.contains(&h) {
                values.push(h);
            }
        }
        values.sort_unstable();
        values.dedup();
        let starts_vec = puzzle.starting_values.clone();
        let starts_set: rustc_hash::FxHashSet<u64> = starts_vec.iter().copied().collect();
        let non_starts: Vec<u64> = values
            .iter()
            .copied()
            .filter(|v| !starts_set.contains(v))
            .collect();
        let recipes = find_all_derivations_in_set(&starts_vec, &non_starts, self.limit);
        let close = |banned: &rustc_hash::FxHashSet<u64>| -> Option<Vec<u64>> {
            let mut seen = starts_set.clone();
            let mut remaining = targets
                .iter()
                .filter(|&&i| !starts_set.contains(&self.nodes[i].value))
                .count();
            if remaining == 0 {
                return Some(values.clone());
            }
            let mut progress = true;
            while progress && remaining > 0 {
                progress = false;
                for &v in &non_starts {
                    if seen.contains(&v) || banned.contains(&v) {
                        continue;
                    }
                    let Some(ds) = recipes.get(&v) else {
                        continue;
                    };
                    if ds.iter().any(|d| {
                        seen.contains(&d.left_val)
                            && seen.contains(&d.right_val)
                            && d.left_val != v
                            && d.right_val != v
                    }) {
                        seen.insert(v);
                        if puzzle.targets.contains(&v) {
                            remaining -= 1;
                        }
                        progress = true;
                    }
                }
            }
            (remaining == 0).then(|| seen.into_iter().collect())
        };

        let rounds = 12usize;
        for attempt in 0..rounds {
            let scope_start = (attempt % ((targets.len() + 3) / 4)) * 4;
            let scope_mask = if attempt % 7 == 0 || targets.len() > 64 {
                u64::MAX
            } else {
                let end = (scope_start + 4).min(targets.len());
                ((1u64 << (end - scope_start)) - 1) << scope_start
            };
            let mut ranking: Vec<(f64, u64)> = self
                .nodes
                .iter()
                .enumerate()
                .filter(|(i, n)| {
                    n.alive && !n.start && !n.target && n.value != 1 && owners[*i] & scope_mask != 0
                })
                .map(|(i, n)| {
                    let mut rank = rng.unit();
                    if owners[i] & !scope_mask == 0 {
                        rank -= 0.19;
                    }
                    if live.contains(&n.value) {
                        rank -= 0.04;
                    }
                    (rank, n.value)
                })
                .collect();
            for (h, _) in self.exchange_helpers().into_iter().take(64) {
                ranking.push((0.12 * (attempt % 5) as f64 + rng.unit(), h));
            }
            ranking.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut banned = rustc_hash::FxHashSet::default();
            for (_, v) in ranking {
                banned.insert(v);
                if close(&banned).is_none() {
                    banned.remove(&v);
                }
            }
            let Some(mut closed) = close(&banned) else {
                continue;
            };
            closed.sort_unstable();
            let mut trial = State::new(self.limit);
            trial.load(puzzle, &closed, &[]);
            trial.prune_redundant(rng);
            if trial.cost() < before && trial.closure_order(rng, 0).is_some() {
                *self = trial;
                return true;
            }
        }
        false
    }

    /// Two-sink joint bridge: remove a shared hub cone and synthesize one/two helpers
    /// that derive both sinks, instead of rebuilding each single cone independently.
    fn pair_hub_rebuild(&mut self, rng: &mut Rng) -> bool {
        let choices: Vec<_> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.alive && !n.start && !n.target && n.value != 1)
            .map(|(i, _)| i)
            .collect();
        if choices.len() < 3 {
            return false;
        }
        let hub = choices[rng.below(choices.len())];
        let mut sinks = Vec::new();
        for &t in &self.nodes[hub].inc {
            let tr = self.triples[t];
            for y in [tr.a, tr.b, tr.c] {
                if y != hub && self.nodes[y].alive && self.nodes[y].target && !sinks.contains(&y) {
                    sinks.push(y);
                }
            }
        }
        if sinks.len() < 2 {
            // Non-target downstream nodes are also useful joint sinks.
            for &t in &self.nodes[hub].inc {
                let tr = self.triples[t];
                for y in [tr.a, tr.b, tr.c] {
                    if y != hub && self.nodes[y].alive && !sinks.contains(&y) {
                        sinks.push(y);
                    }
                }
            }
        }
        sinks.truncate(2);
        if sinks.len() != 2 {
            return false;
        }
        let mut required = std::collections::HashSet::new();
        let mut stack = vec![hub];
        while let Some(v) = stack.pop() {
            if self.nodes[v].target || required.contains(&v) {
                continue;
            }
            required.insert(v);
            for &t in &self.nodes[v].inc {
                let tr = self.triples[t];
                if tr.c == v {
                    for p in [tr.a, tr.b] {
                        if p != v && self.nodes[p].alive && !required.contains(&p) {
                            stack.push(p);
                        }
                    }
                }
            }
        }
        let mut trial = self.clone();
        for &v in &required {
            trial.remove(v);
        }
        let retained = trial.alive_values();
        let mut s1 = std::collections::HashSet::new();
        for (i, &a) in retained.iter().enumerate() {
            for &b in &retained[i..] {
                s1.extend(pair_values(a, b, self.limit));
            }
        }
        let y1 = self.nodes[sinks[0]].value;
        let y2 = self.nodes[sinks[1]].value;
        let mut candidates = Vec::new();
        for &a in &retained {
            for (_, w) in inverse_pairs(y1, a, self.limit) {
                if s1.contains(&w) && trial.get(w).is_none() {
                    candidates.push(w);
                }
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        for start in 0..candidates.len().min(96) {
            let w = candidates[(start + rng.below(candidates.len().max(1))) % candidates.len()];
            let mut attempt = trial.clone();
            if attempt.insert(w, false, rng.unit()).is_none() {
                continue;
            }
            let pool = attempt.alive_values();
            if derivation_one(y2, &pool, self.limit).is_some()
                && attempt.closure_order(rng, 0).is_some()
            {
                attempt.prune_redundant(rng);
                *self = attempt;
                return true;
            }
        }
        false
    }

    /// Cone-cut rebuild: remove a helper's dependent cone and repair it in one/two new values.
    fn bridge_rebuild(&mut self, rng: &mut Rng) -> bool {
        let choices: Vec<_> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.alive && !n.start && !n.target && n.value != 1)
            .map(|(i, _)| i)
            .collect();
        if choices.is_empty() {
            return false;
        }
        let xi = choices[rng.below(choices.len())];
        let mut removed = Vec::new();
        let mut stack = vec![xi];
        while let Some(v) = stack.pop() {
            if self.nodes[v].start
                || self.nodes[v].target
                || self.nodes[v].value == 1
                || removed.contains(&v)
            {
                continue;
            }
            removed.push(v);
            for &t in &self.nodes[v].inc {
                let tr = self.triples[t];
                if tr.c == v && !removed.contains(&tr.a) {
                    stack.push(tr.a);
                }
            }
        }
        if removed.len() < 2 {
            return false;
        }
        let cut: Vec<_> = removed.iter().map(|&i| self.nodes[i].value).collect();
        for &v in &cut {
            if let Some(i) = self.get(v) {
                self.remove(i);
            }
        }
        let retained = self.alive_values();
        let mut s1 = std::collections::HashSet::new();
        for (i, &a) in retained.iter().enumerate() {
            for &b in &retained[i..] {
                for v in pair_values(a, b, self.limit) {
                    s1.insert(v);
                }
            }
        }
        let old_cut: std::collections::HashSet<u64> = cut.iter().copied().collect();
        let missing: Vec<u64> = cut
            .iter()
            .copied()
            .filter(|v| !retained.contains(v))
            .collect();
        let mut repair: Vec<(u64, Op, u64, u64)> = Vec::new();
        let mut ok = true;
        // First repair every sink directly from K when possible.
        for &v in &missing {
            if let Some((op, a, b)) = derivation_one(v, &retained, self.limit) {
                repair.push((v, op, a, b));
                self.insert(v, old_cut.contains(&v), rng.unit());
            } else {
                let mut found = None;
                for &a in &retained {
                    for (op, b) in inverse_pairs(v, a, self.limit) {
                        if self.get(b).is_none()
                            && derivation_one(b, &retained, self.limit).is_some()
                        {
                            found = Some((op, a, b));
                            break;
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                }
                // Full-D2 lateral rebuild: X = A*B - R or X = R - A*B.
                if found.is_none() && removed.len() >= 2 {
                    let mut checks = 0usize;
                    'outer: for (i, &a) in retained.iter().enumerate() {
                        for &b in &retained[i..] {
                            let Some(p) = Op::Mul.eval(a, b, self.limit) else {
                                continue;
                            };
                            let r = if p > v { p - v } else { v - p };
                            if r != 0 && (retained.contains(&r) || s1.contains(&r)) {
                                let op = if p > v { Op::Add } else { Op::Sub };
                                found = Some((op, p, r));
                                break 'outer;
                            }
                            checks += 1;
                            if checks >= 20_000 {
                                break 'outer;
                            }
                        }
                    }
                }
                let Some((op, a, b)) = found else {
                    ok = false;
                    break;
                };
                if let Some((op2, c, d)) = derivation_one(b, &retained, self.limit) {
                    repair.push((b, op2, c, d));
                    self.insert(b, false, rng.unit());
                    repair.push((v, op, a, b));
                    self.insert(v, old_cut.contains(&v), rng.unit());
                } else {
                    ok = false;
                    break;
                }
            }
        }
        // One final deep pass can introduce a helper shared by several missing sinks.
        if ok {
            for &v in &missing {
                if self.get(v).is_none() {
                    let mut found = None;
                    for &a in &retained {
                        for (op, b) in inverse_pairs(v, a, self.limit) {
                            if self.get(b).is_some() || s1.contains(&b) {
                                found = Some((op, a, b));
                                break;
                            }
                        }
                        if found.is_some() {
                            break;
                        }
                    }
                    if let Some((op, a, b)) = found {
                        if self.get(b).is_none() {
                            let Some((op2, c, d)) = derivation_one(b, &retained, self.limit) else {
                                ok = false;
                                break;
                            };
                            repair.push((b, op2, c, d));
                            self.insert(b, false, rng.unit());
                        }
                        repair.push((v, op, a, b));
                        self.insert(v, old_cut.contains(&v), rng.unit());
                    } else {
                        ok = false;
                        break;
                    }
                }
            }
        }
        if !ok || self.closure_order(rng, 0).is_none() {
            for (v, _, _, _) in repair {
                if let Some(i) = self.get(v) {
                    self.remove(i);
                }
            }
            for &v in &cut {
                self.insert(v, self.nodes[xi].target, rng.unit());
            }
            return false;
        }
        self.prune_redundant(rng);
        true
    }
}

fn derivation_one(value: u64, pool: &[u64], limit: u64) -> Option<(Op, u64, u64)> {
    for &a in pool {
        for (op, b) in inverse_pairs(value, a, limit) {
            if pool.contains(&b) {
                return Some((op, a, b));
            }
        }
    }
    None
}

fn dag_for(puzzle: &Puzzle, program: &Program) -> Option<ValueDag> {
    ValueDag::from_program(puzzle, program).ok()
}

/// Register-Pressure-Aware Value-Set Hypergraph Annealer (`reg_triwalk`).
pub struct RegTriwalkEngine;

impl RegTriwalkEngine {
    fn consider(
        state: &State,
        puzzle: &Puzzle,
        config: &EngineConfig,
        rng: &mut Rng,
        incumbent: &mut Option<CandidateSolution>,
        lineage_len: usize,
    ) {
        let Some((program, peak)) = state.schedule(puzzle, rng, 6) else {
            return;
        };
        if verify_program(puzzle, &program).is_err() {
            return;
        }
        let better = incumbent.as_ref().is_none_or(|best| {
            program.len() < best.program.len()
                || (config.accept_lower_peak_equal_len
                    && program.len() == best.program.len()
                    && peak < best.peak_registers)
        });
        if better
            && (program.len() < lineage_len
                || incumbent.is_none()
                || config.accept_lower_peak_equal_len)
        {
            *incumbent = Some(CandidateSolution {
                puzzle_id: puzzle.id.clone(),
                program,
                peak_registers: peak,
                engine_name: "reg_triwalk",
            });
        }
    }

    fn search(
        puzzle: &Puzzle,
        state: &mut State,
        config: &EngineConfig,
        deadline: Instant,
        incumbent: &mut Option<CandidateSolution>,
        rng: &mut Rng,
    ) {
        let start = Instant::now();
        let total = config.time_budget.as_secs_f64().max(0.001);
        let mut current_cost = state.cost();
        let mut best_known = incumbent
            .as_ref()
            .map_or(current_cost + 2, |c| c.program.len());
        let spare_max = if puzzle.targets.len() >= 80 { 28 } else { 12 };
        let geometric = (config.seed & 3) == 0;
        let mut best_state = state.clone();
        let mut feasible_state = state.clone();
        let mut last_bridge = Instant::now();
        let mut variants: Vec<State> = Vec::new();
        let mut iterations = 0usize;
        while Instant::now() < deadline {
            iterations += 1;
            let elapsed = start.elapsed().as_secs_f64();
            let frac = (elapsed / total).min(1.0);
            let phase = (frac * 3.0).min(2.999) as usize;
            let phase_frac = frac * 3.0 - phase as f64;
            let budget = if phase == 2 {
                0
            } else {
                (spare_max as f64 * (1.0 - phase_frac)).round() as usize
            };
            if state.pairs.candidates.is_empty() {
                break;
            }
            let mut choices = state.pairs.candidates.clone();
            if puzzle.targets.len() >= 160 && choices.len() > 64 {
                choices.truncate(64);
            }
            let w = choices[rng.below(choices.len())];
            if state.get(w).is_some() {
                continue;
            }
            let before = current_cost;
            let Some(added) = state.insert(w, false, rng.unit()) else {
                continue;
            };
            let mut dropped = Vec::new();
            let candidates: Vec<_> = state
                .nodes
                .iter()
                .enumerate()
                .filter(|(i, n)| i != &added && n.alive && !n.start && !n.target && n.value != 1)
                .map(|(i, _)| i)
                .collect();
            let mut ranked: Vec<_> = candidates
                .into_iter()
                .map(|i| {
                    (
                        i,
                        Reverse(state.nodes[i].span),
                        Reverse(state.nodes[i].inc.len()),
                        rng.below(8),
                    )
                })
                .collect();
            ranked.sort_by_key(|&(i, span, degree, jitter)| (span, degree, i, jitter));
            let candidates: Vec<_> = ranked.into_iter().map(|(i, _, _, _)| i).collect();
            // Keep a redundant superset while slack remains, instead of pruning every bridge.
            let drop_limit = if budget > 0 && current_cost <= best_known + budget {
                0
            } else {
                3
            };
            for i in candidates {
                if state.drop_if_possible(i) {
                    dropped.push(i);
                }
                if dropped.len() >= drop_limit {
                    break;
                }
            }
            current_cost = state.cost();
            let delta = current_cost as f64 - before as f64;
            let accept = delta <= 0.0
                || (budget > 0 && current_cost <= best_known + budget)
                || (current_cost <= best_known + 3
                    && (geometric || rng.unit() < (-delta / (0.35 * (1.0 - frac) + 0.03)).exp()));
            if !accept {
                state.remove(added);
                for &i in &dropped {
                    let n = &state.nodes[i];
                    state.insert(n.value, n.target, n.position);
                }
                current_cost = state.cost();
            }
            if accept && current_cost < best_known {
                best_state = state.clone();
                best_known = current_cost;
                Self::consider(state, puzzle, config, rng, incumbent, current_cost);
                if let Some(c) = incumbent.as_ref() {
                    best_known = best_known.min(c.program.len());
                }
            }
            if accept && iterations % 256 == 0 {
                let mut probe = state.clone();
                let collapsed = probe.prune_redundant(rng);
                if collapsed > 0 {
                    Self::consider(&probe, puzzle, config, rng, incumbent, probe.cost());
                }
                if variants.len() >= 8 {
                    variants.swap_remove(rng.below(variants.len()));
                }
                variants.push(state.clone());
            }
            if budget == 0 && iterations % 1024 == 0 && !variants.is_empty() {
                if rng.below(2) == 0 {
                    let other = variants[rng.below(variants.len())].clone();
                    let mut union = state.clone();
                    for n in other.nodes.iter().filter(|n| n.alive && !n.start) {
                        union.insert(n.value, n.target, rng.unit());
                    }
                    *state = union;
                    state.prune_redundant(rng);
                } else {
                    *state = feasible_state.clone();
                }
                current_cost = state.cost();
            }
            if budget == 0 && iterations % 512 == 0 {
                if let Some((program, peak)) = state.schedule(puzzle, rng, 8) {
                    if program.len() <= best_known && peak <= puzzle.registers {
                        feasible_state = state.clone();
                        let better = incumbent.as_ref().is_none_or(|best| {
                            program.len() < best.program.len()
                                || (config.accept_lower_peak_equal_len
                                    && program.len() == best.program.len()
                                    && peak < best.peak_registers)
                        });
                        if better {
                            *incumbent = Some(CandidateSolution {
                                puzzle_id: puzzle.id.clone(),
                                program,
                                peak_registers: peak,
                                engine_name: "reg_triwalk",
                            });
                            best_known = best_known.min(current_cost);
                            best_state = state.clone();
                        }
                    }
                }
            }
            if iterations % 16384 == 0 && Instant::now() < deadline {
                if state.quartet_rebuild(puzzle, rng) {
                    current_cost = state.cost();
                    best_state = state.clone();
                    Self::consider(state, puzzle, config, rng, incumbent, current_cost);
                }
            }
            if iterations % 4096 == 0 && Instant::now() < deadline {
                let saved = state.cost();
                if state.knockout(rng) && state.cost() < saved {
                    current_cost = state.cost();
                    best_state = state.clone();
                    Self::consider(state, puzzle, config, rng, incumbent, current_cost);
                }
            }
            if iterations % 2048 == 0 {
                let saved = state.cost();
                if state.pair_hub_rebuild(rng) {
                    current_cost = state.cost();
                    if current_cost < saved {
                        best_state = state.clone();
                        Self::consider(state, puzzle, config, rng, incumbent, current_cost);
                    }
                }
            }
            let bridge_due = last_bridge.elapsed() > Duration::from_millis(250);
            if bridge_due && iterations % 8 == 0 {
                if state.bridge_rebuild(rng) {
                    current_cost = state.cost();
                    if current_cost < best_known {
                        best_state = state.clone();
                        best_known = current_cost;
                    }
                    Self::consider(state, puzzle, config, rng, incumbent, current_cost);
                    last_bridge = Instant::now();
                }
            }
            if iterations % 128 == 0 && Instant::now() < deadline {
                Self::consider(state, puzzle, config, rng, incumbent, current_cost);
            }
        }
        best_state.prune_redundant(rng);
        Self::consider(
            &best_state,
            puzzle,
            config,
            rng,
            incumbent,
            best_state.cost(),
        );
    }
}

impl OptimizationEngine for RegTriwalkEngine {
    fn name(&self) -> &'static str {
        "reg_triwalk"
    }

    fn optimize(
        &self,
        puzzle: &Puzzle,
        lineage_pool: &[Program],
        config: &EngineConfig,
    ) -> Result<Vec<CandidateSolution>> {
        let mut rng = Rng::new(
            (config.seed
                ^ 0x9e3779b97f4a7c15
                ^ puzzle
                    .id
                    .bytes()
                    .fold(0u64, |a, b| a.rotate_left(1) ^ b as u64))
            .max(1),
        );
        let deadline = Instant::now() + config.time_budget;
        let mut lineages = Vec::new();
        for program in lineage_pool {
            let Some(dag) = dag_for(puzzle, program) else {
                continue;
            };
            if !lineages.iter().any(|d: &ValueDag| d.order == dag.order) {
                lineages.push(dag);
            }
        }
        if lineages.is_empty() {
            return Ok(Vec::new());
        }
        let mut incumbent: Option<CandidateSolution> = None;
        for program in lineage_pool {
            if verify_program(puzzle, program).is_err() {
                continue;
            }
            let Ok(profile) = analyze_liveness(puzzle, program) else {
                continue;
            };
            if profile.peak_registers > puzzle.registers {
                continue;
            }
            let better = incumbent.as_ref().is_none_or(|best| {
                program.len() < best.program.len()
                    || (config.accept_lower_peak_equal_len
                        && program.len() == best.program.len()
                        && profile.peak_registers < best.peak_registers)
            });
            if better {
                incumbent = Some(CandidateSolution {
                    puzzle_id: puzzle.id.clone(),
                    program: program.clone(),
                    peak_registers: profile.peak_registers,
                    engine_name: "reg_triwalk",
                });
            }
        }
        lineages.sort_by_key(|d| d.order.len());
        let mut seeds: Vec<Vec<u64>> = lineages.iter().map(|d| d.order.clone()).collect();
        for i in 1..lineages.len().min(4) {
            let set: std::collections::HashSet<u64> = lineages[i].order.iter().copied().collect();
            let intersection: Vec<u64> = lineages[0]
                .order
                .iter()
                .copied()
                .filter(|v| set.contains(v))
                .collect();
            let mut union = lineages[0].order.clone();
            for &v in &lineages[i].order {
                if !union.contains(&v) {
                    union.push(v);
                }
            }
            if !intersection.is_empty() {
                seeds.push(intersection);
            }
            seeds.push(union);
        }
        let mut best_state: Option<State> = None;
        let mut best_cost = usize::MAX;
        let mut seed_index = 0;
        while seed_index < seeds.len() && Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let slice = if seed_index + 1 == seeds.len() {
                remaining
            } else {
                (remaining / (seeds.len() - seed_index) as u32).max(Duration::from_millis(1))
            };
            let mut state = State::new(puzzle.value_limit);
            state.load(puzzle, &seeds[seed_index], &[]);
            state.prune_targets();
            state.prune_redundant(&mut rng);
            if (0..6).all(|mode| state.closure_order(&mut rng, mode).is_none()) {
                seed_index += 1;
                continue;
            }
            Self::consider(
                &state,
                puzzle,
                config,
                &mut rng,
                &mut incumbent,
                state.cost(),
            );
            if state.cost() < best_cost {
                best_cost = state.cost();
                best_state = Some(state.clone());
            }
            let local_deadline = (Instant::now() + slice).min(deadline);
            Self::search(
                puzzle,
                &mut state,
                config,
                local_deadline,
                &mut incumbent,
                &mut rng,
            );
            if state.cost() < best_cost {
                best_cost = state.cost();
                best_state = Some(state);
            }
            seed_index += 1;
        }
        if let Some(state) = best_state {
            Self::consider(
                &state,
                puzzle,
                config,
                &mut rng,
                &mut incumbent,
                state.cost(),
            );
        }
        Ok(incumbent.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use santa_core::Insn;
    use std::path::Path;

    fn fixtures() -> (Vec<Puzzle>, std::collections::HashMap<String, Program>) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let puzzles = santa_core::load_puzzles(&root.join("data/raw/puzzles.csv"), None).unwrap();
        let mut programs = std::collections::HashMap::new();
        for file in [
            "data/bks/best_submission.csv",
            "data/raw/sample_submission.csv",
        ] {
            let data = std::fs::read_to_string(root.join(file)).unwrap();
            for line in data.lines().skip(1) {
                let Some((id, program)) = line.split_once(',') else {
                    continue;
                };
                let id = id.trim_matches('"');
                let json = program.trim_matches('"').replace("\"\"", "\"");
                if let Ok(p) = santa_core::parse_program_json(&json) {
                    programs.entry(id.to_string()).or_insert(p);
                }
            }
        }
        (puzzles, programs)
    }

    fn run(puzzle: &Puzzle, pool: &[Program], seed: u64) -> CandidateSolution {
        let config = EngineConfig {
            time_budget: Duration::from_millis(250),
            seed,
            accept_lower_peak_equal_len: true,
        };
        let mut out = RegTriwalkEngine.optimize(puzzle, pool, &config).unwrap();
        assert!(!out.is_empty(), "no candidate for {}", puzzle.id);
        let cand = out.remove(0);
        verify_program(puzzle, &cand.program).unwrap();
        assert!(cand.peak_registers <= puzzle.registers);
        assert_eq!(
            cand.peak_registers,
            analyze_liveness(puzzle, &cand.program)
                .unwrap()
                .peak_registers
        );
        cand
    }

    #[test]
    fn real_small_puzzles_produce_valid_shorter_programs() {
        let (puzzles, programs) = fixtures();
        for id in ["scored_0009", "scored_0014", "scored_0019", "scored_0050"] {
            let puzzle = puzzles.iter().find(|p| p.id == id).unwrap();
            let original = &programs[id];
            let mut regs = vec![0u64; puzzle.registers];
            for (i, &v) in puzzle.starting_values.iter().enumerate() {
                regs[i] = v;
            }
            for &ins in original {
                let a = regs[ins.src1 as usize];
                let b = regs[ins.src2 as usize];
                regs[ins.dst as usize] = ins.op.eval(a, b, puzzle.value_limit).unwrap();
            }
            let mut perturbed = original.clone();
            // Append duplicate computations: the value set is unchanged, only the program is longer.
            for k in 0..8u8 {
                perturbed.push(Insn::new(Op::Div, 0, 0, 40 + k));
            }
            verify_program(puzzle, &perturbed).unwrap();
            let cand = run(puzzle, &[perturbed.clone(), original.clone()], 7);
            assert!(
                cand.program.len() < perturbed.len(),
                "{} {} -> {}",
                id,
                perturbed.len(),
                cand.program.len()
            );
        }
    }

    #[test]
    fn frontier_programs_stay_register_feasible() {
        let (puzzles, programs) = fixtures();
        for id in ["scored_0100", "scored_0300", "scored_0500", "scored_1000"] {
            let puzzle = puzzles.iter().find(|p| p.id == id).unwrap();
            let original = &programs[id];
            let cand = run(puzzle, std::slice::from_ref(original), 11);
            assert!(cand.program.len() <= original.len());
            assert!(cand.peak_registers <= 48);
        }
    }

    #[test]
    fn closure_and_pair_updates_are_incremental() {
        let puzzle = Puzzle {
            id: "unit".into(),
            family: "tiny".into(),
            starting_values: vec![2, 3],
            targets: vec![6],
            value_limit: 20,
            registers: 48,
        };
        let mut state = State::new(puzzle.value_limit);
        state.load(&puzzle, &[5, 6], &[]);
        assert!(state.closure_order(&mut Rng::new(1), 0).is_some());
        let count = state.cost();
        assert!(state.pairs.candidates.contains(&1));
        let five = state.get(5).unwrap();
        assert!(state.drop_if_possible(five));
        assert_eq!(state.cost(), count - 1);
        state.insert(5, false, 0.0);
        assert!(state.closure_order(&mut Rng::new(1), 0).is_some());
        let cloned = state.clone();
        assert_eq!(cloned.alive_values(), state.alive_values());
        assert_eq!(cloned.cost(), state.cost());
    }

    #[test]
    fn bridge_rebuild_preserves_closure() {
        let puzzle = Puzzle {
            id: "bridge".into(),
            family: "tiny".into(),
            starting_values: vec![2, 3],
            targets: vec![17],
            value_limit: 100,
            registers: 48,
        };
        let program = vec![
            Insn::new(Op::Add, 0, 1, 2),
            Insn::new(Op::Mul, 1, 2, 3),
            Insn::new(Op::Add, 0, 3, 4),
        ];
        verify_program(&puzzle, &program).unwrap();
        let dag = dag_for(&puzzle, &program).unwrap();
        let mut state = State::new(puzzle.value_limit);
        state.load(&puzzle, &dag.order, &[]);
        let _ = state.bridge_rebuild(&mut Rng::new(9));
        assert!(state.closure_order(&mut Rng::new(1), 0).is_some());
        assert!(state.schedule(&puzzle, &mut Rng::new(1), 4).is_some());
        let _ = state.pair_hub_rebuild(&mut Rng::new(11));
        assert!(state.closure_order(&mut Rng::new(1), 0).is_some());
    }
}
