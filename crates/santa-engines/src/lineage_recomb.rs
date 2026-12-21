use crate::{CandidateSolution, EngineConfig, OptimizationEngine};
use anyhow::Result;
use santa_core::{Program, Puzzle};

/// Multi-Lineage Pool Hypergraph Crossover & 2-Hop Bridge Finder (`lineage_recomb`).
/// Owned by Worker 3.
pub struct LineageRecombEngine;

impl OptimizationEngine for LineageRecombEngine {
    fn name(&self) -> &'static str {
        "lineage_recomb"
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
