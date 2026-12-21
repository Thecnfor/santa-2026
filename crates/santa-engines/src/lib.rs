use anyhow::Result;
use santa_core::{Program, Puzzle};
use std::time::Duration;

pub mod cluster_lns;
pub mod lineage_recomb;
pub mod reg_triwalk;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub time_budget: Duration,
    pub seed: u64,
    pub accept_lower_peak_equal_len: bool,
}

#[derive(Debug, Clone)]
pub struct CandidateSolution {
    pub puzzle_id: String,
    pub program: Program,
    pub peak_registers: usize,
    pub engine_name: &'static str,
}

pub trait OptimizationEngine: Send + Sync {
    fn name(&self) -> &'static str;

    fn optimize(
        &self,
        puzzle: &Puzzle,
        lineage_pool: &[Program],
        config: &EngineConfig,
    ) -> Result<Vec<CandidateSolution>>;
}
