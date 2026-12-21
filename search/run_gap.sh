#!/bin/bash
cd /srv/workspace/santa-2026/search
PY=/tmp/santa_opt/bin/python
LONGCFG="--cap 1 --T 0.2 --rb 0.85 --deep 0.4 --pu0 0.02 --pu1 0.0005;--cap 2 --T 0.2 --rb 0.85 --deep 0.4 --pu0 0.02 --pu1 0.0005;--cap 2 --T 0.2 --rb 0.85 --deep 0.4;--cap 3 --T 0.2 --rb 0.85 --deep 0.2 --pu0 0.05 --pu1 0.001"
while true; do
  $PY src/tri_driver.py --mode best --only work/top_gap_ids.txt --secs 300 --jobs 3 --budget 1200 --variant-prob 0.5 --tag gap --extra "$LONGCFG" >> work/tri.log 2>&1
done
