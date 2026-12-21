use crate::{CandidateSolution, EngineConfig, OptimizationEngine};
use anyhow::Result;
use santa_core::{Program, Puzzle};

/// Multi-Target Cluster-Destroy & Shared-Layer Constructor (`cluster_lns`).
/// Owned by Worker 3.
pub struct ClusterLnsEngine;

impl OptimizationEngine for ClusterLnsEngine {
    fn name(&self) -> &'static str {
        "cluster_lns"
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
