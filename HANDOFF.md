# Santa 2026 交接说明

## 当前已验证状态

- BKS：`data/bks/best_submission.csv`
- 验证结果：`1000/1000` 个程序有效
- 总指令数：`124,165`
- 48-register wall：`32/1000`
- 公开下界合计：`123,888`，其中 `171` 个谜题存在已证明差距
- 本地测试：`cargo test --release --workspace`，`12/12` 通过
- 目标：Gold 需要 `<= 120,000`，仅消除公开下界差距仍不够，需要继续改进值集合合成。

`data/bks/lineage_pool.json` 已纳入版本控制；当前包含 6,418 个不同的有效程序。提交前请始终运行：

```bash
cargo test --release --workspace
target/release/santa verify
```

## 工程结构

Rust workspace， edition 2024：

- `crates/santa-core`：谜题、程序、值集合 DAG、验证与谱系数据
- `crates/santa-sched`：寄存器感知调度、重物化与低峰值重排
- `crates/santa-engines`：搜索与重组引擎
- `crates/santa-cli`：BKS 保险库、并行优化、ingest/verify/atlas

不要用临时搜索输出直接覆盖 BKS。先导入并验证，再提交。

## 已实现的搜索能力

- Sethi–Ullman 调度变体与动态重物化救援
- spare-value annealing、非破坏性 collapse、pair-hub rebuild、inverse-chain repair、Full-D2 rebuild
- 随机优先级 banning closure crossover，支持多档案排序
- Rust `exchange_helpers`、`knockout`、`quartet_rebuild`
- `cluster_lns` 的 bilinear product-offset/congruence inverse beam
- gap 优先排序、显式谜题过滤、wall 过滤与 lineage 持久化

## 常用命令

```bash
# 完整验证
cargo test --release --workspace
target/release/santa verify

# 查看瓶颈
target/release/santa atlas

# 优先搜索已证明差距最大的谜题
target/release/santa optimize \
  --gap-csv data/meta/target_lengths.csv \
  --budget-secs 8 --threads 12 --limit-puzzles 96 --seed 42

# 只搜索指定谜题
target/release/santa optimize \
  --only scored_0001,scored_0002 --budget-secs 30 --threads 2
```

## 外部引擎桥接

`scripts/hyperwalk_io.py` 支持 BKS 到 pfmt 的导出以及 R-record 导入：

```bash
python3 scripts/hyperwalk_io.py export data/raw/puzzles.csv /tmp/opencode/all.pfmt \
  --split-dir /tmp/opencode/all_pfmt
```

MEGA-LNS 的 V-record 是候选值集合，不是可提交程序。必须重建值集合、完成寄存器调度并重新验证后才能 ingest。现有 import 只处理四字段 R/V 记录。

## 已测试但未带来 BKS 改进的路径

- HyperWalk、TriWalk：Top-12 proven-gap 谜题无改进
- RB-WRS：6 个高 gap 谜题各 120 秒，全部 `delta=0`
- MEGA-LNS：6 个高 gap 谜题的 17 个 V-record 均不优于当前 BKS
- Rust triwalk portfolio：96 个 gap 优先谜题各 8 秒，分数不变
- 新 `knockout` / `quartet_rebuild` 的首次广泛 sweep 无改进

这些结果不代表对应方向永久无效，但不要重复相同参数和相同输入，优先改变搜索预算、邻域或种子。

## 下一步建议

1. 对 `cluster_lns` 的 bilinear inverse beam 做有界参数 sweep，并记录每种配置的 verified delta。
2. 将 RB-WRS / MEGA-LNS 的 latent-factor 与 hub-mask 思路移植到 `lineage_recomb`，但必须保留完整验证与调度。
3. 优先攻击 proven-gap 最大的谜题和最长谜题；同时保留广泛搜索，因为 Gold 缺口远大于公开下界缺口。
4. 若本地搜索无产出，可使用临时 GCP 32-vCPU 实例；结果收割后立即删除实例。
5. 所有改进先进入 lineage pool，再由 `santa verify` 确认后更新 BKS。

## 参考实现

- HyperWalk / TriWalk / RB-WRS / MEGA-LNS
- elf-multiplier：`translated_products`、`latent_factors`
- wangjakie strategies：priority-banning crossover

外部实现仅作为算子参考；最终 BKS 必须由本仓库的验证器重新验证。


## 2026-12-21 晚更新（search 管线）

- 新工作区 `search/`（已提交）：连续运行 CPU triwalk 长退火（焦点 + 全局）、elfopt kicks、仓库 Rust 引擎 lane、P104-100 GPU 值集 LNS（plateau 游走）、每 10 分钟自动合并公开 frontier kernel、每 15 分钟 ingest 回 BKS。
- 公开程序合并：124,165 → **124,161**（= 当前公开 frontier 世界第一公开分；LB 榜首 wata=119,366 仍为私有）。
- 公开长度证明（liuzewen 124,053 / pawekonrad / yashashmathur01）→ `search/work/focus_ids.txt`（171 谜题，-277 证明），两车队都做了 gap-guided 加权（公开实测命中率 1.6×）。
- archive 池 ~28k 等长变体喂 plateau walking；lineage pool 已同步至 8,891 程序。
- 重要：`santa ingest` 不加载现有 lineage_pool.json（会覆盖成仅输入文件里的程序）；harvest 现在同时 ingest pool JSON 快照。
- `santa sched-set` 新子命令可对任意值集调用 Rust 调度器（注意：对 ~200 值的大集合容易失败）。


## 2026-12-22 上午更新（公开前沿已到极限）

- 目前 BKS = **124,147**（verify 1000/1000），= 公开 Kaggle frontier 第一（铜牌线）。今日公开前沿 124,165 → 124,147，全部由 automerge 自动吸收。
- **全量公开扫描**：下载全部 697 个 santa-2026 kernel 输出，合并 465 个 submission 文件 → **0 个更短程序**；+6359 等长变体入 archive。我们已在真正的公开 frontier 上。
- 讨论区共识（可复核）：多个团队 >1000 CPU-h 验证 124,147 为深度局部最优——triwalk/vglns/hyperwalk/mega_lns/CP-SAT 重组/E-graph/NRPA/学习启发式/2-op GPU sniper/window superopt 全部 0 收益。
- 本机机器搜索 17h+（triwalk 长退火 600s×数百次、elfopt kicks、GPU LNS 双 worker ~2.7 亿迭代、GPU (2,2)-split 全 1000 谜题 sweep、CP-SAT 大并集重组、co_beam 全新构造）全部 0 严格收益。
- 结论：120,000（榜前 ~4 私有水平）用公开方法/本机算力不可达；继续跑 automerge 等公开前沿下探 + 车队保底。
