# santa-2026

Kaggle [santa-2026](https://www.kaggle.com/competitions/santa-2026) 比赛工作台。

## 状态

- 比赛：`santa-2026`，截止 2027-01-28 23:59（Featured，$50,000）。
- 已验证 BKS：`124,165`，`1000/1000` 个程序有效；32 个谜题达到 48-register wall。
- 测试：`cargo test --release --workspace`，12/12 通过。
- 工作区：Rust edition 2024，四个 crate：`santa-core`、`santa-sched`、`santa-engines`、`santa-cli`。
- 详细现状、已试路径和下一步见 [`HANDOFF.md`](HANDOFF.md)。

## 验证与优化

```bash
cargo test --release --workspace
target/release/santa verify
target/release/santa optimize \
  --gap-csv data/meta/target_lengths.csv \
  --budget-secs 8 --threads 12 --limit-puzzles 96
```

`data/bks/best_submission.csv` 是已验证的 BKS，`data/bks/lineage_pool.json` 是持久化谱系池。不要在未运行 `santa verify` 的情况下提交搜索结果。

## 数据文件

`practice_puzzles.csv`（86 KB，200 行）、`puzzles.csv`（407 KB，1000 行）、`sample_submission.csv`（20 MB，1000 行）。

已下载并解压到 `data/raw/`。提交格式：`id,program`，`program` 是 JSON 数组，每项为 `[操作, 寄存器a, 寄存器b, 目标寄存器]`。

## 常用命令

```bash
kaggle competitions download -c santa-2026 -p data/raw
unzip -o data/raw/santa-2026.zip -d data/raw
kaggle competitions submit -c santa-2026 -f submissions/submission.csv -m "baseline"
```

## 目录

- `data/raw/` — 原始数据（已 gitignore）
- `data/processed/` — 处理后数据（已 gitignore）
- `notebooks/` — 探索与分析
- `src/` — 训练 / 推理代码
- `submissions/` — 提交文件
