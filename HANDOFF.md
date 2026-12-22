# Santa 2026 交接说明

## 当前已验证状态

- BKS：`data/bks/best_submission.csv`，总指令数 **124,146**（`santa verify` 1000/1000 有效）
- 公开排行榜：第一 119,119；Gold 线约 121,787；公开 frontier 与我们同步
- 公开下界 `data/meta/target_lengths.csv` 合计 123,888；12 个谜题已低于目标长度
- 已提交 Kaggle：submission `60247821`，官方 publicScore 124,146
- `data/bks/lineage_pool.json` 已纳入版本控制

提交前始终运行：

```bash
cargo test --release --workspace
target/release/santa verify
```

## 工程结构

Rust workspace（edition 2024）：`santa-core`（验证/ValueDag/BksVault）、`santa-sched`（寄存器感知调度）、`santa-engines`（reg_triwalk / lineage_recomb / cluster_lns）、`santa-cli`（`santa` 二进制：verify/optimize/ingest/atlas）。

搜索车队在 `search/`：`run_cpu.sh`（triwalk/elfopt）、`run_gap.sh`（gap 优先）、`run_rust.sh`（Rust 引擎）、`run_gpu.sh` + `run_gpu2.sh`（GPU LNS）、`auto_merge.sh`（吸收公开 frontier kernel/数据集）、`harvest.sh`（ingest 回 BKS）、`watch.sh`/`status.sh`。运行时数据在 `search/work/`（gitignore）。

## 已尝试且无严格收益的方向

- 公开 frontier 扫描：全部 697 个 santa-2026 kernel（465 个 submission）0 严格更短程序；已吸收所有公开程序数据集
- 本机 CPU triwalk 长退火 / gap 优先 / elfopt kicks、Rust 引擎 lane：0 收益
- 双 GPU LNS（含 plateau 游走）、GPU (2,2)-split 全 1000 谜题 sweep：0 收益
- CP-SAT 大并集重组、从零构造（co_beam / cons.cpp）：远劣于 BKS
- 讨论区共识：124,147/124,146 为深度局部最优；顶尖团队使用私有管线

不要用临时搜索输出直接覆盖 BKS。新改进必须经 `santa ingest` + `santa verify` 入库。
