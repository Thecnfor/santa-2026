use crate::{CandidateSolution, EngineConfig, OptimizationEngine};
use anyhow::Result;
use santa_core::{Program, Puzzle};

/// Register-Pressure-Aware Value-Set Hypergraph Annealer (`reg_triwalk`).
/// Owned by Worker 2.
pub struct RegTriwalkEngine;

impl OptimizationEngine for RegTriwalkEngine {
    fn name(&self) -> &'static str {
        "reg_triwalk"
    }

    fn optimize(
        &self,
        _puzzle: &Puzzle,
        _lineage_pool: &[Program],
        _config: &EngineConfig,
    ) -> Result<Vec<CandidateSolution>> {
        Ok(Vec::new())
    }
}
