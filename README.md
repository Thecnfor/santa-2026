# santa-2026

Kaggle [santa-2026](https://www.kaggle.com/competitions/santa-2026) 比赛工作台。

## 状态

- 比赛：`santa-2026`，截止 2027-01-28 23:59（Featured，$50,000）。
- CLI：`kaggle --version` → 2.2.5（`uv tool install kaggle --with six`）。
- 凭证：`~/.kaggle/kaggle.json`，权限 600；已通过 `kaggle competitions list -s santa-2026` 验证。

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
