#!/bin/bash
cd /srv/workspace/santa-2026/search
PY=/tmp/santa_opt/bin/python
LONGCFG="--cap 1 --T 0.2 --rb 0.85 --deep 0.4 --pu0 0.02 --pu1 0.0005;--cap 2 --T 0.2 --rb 0.85 --deep 0.4 --pu0 0.02 --pu1 0.0005;--cap 2 --T 0.2 --rb 0.85 --deep 0.4;--cap 3 --T 0.2 --rb 0.85 --deep 0.2 --pu0 0.05 --pu1 0.001;--cap 2 --T 0.2 --rb 0.6 --deep 0.1;--cap 2 --T 0.25 --rb 0.85 --deep 0.4 --pu0 0.02 --pu1 0.0005"
while true; do
  # gap-guided long anneals on proven-gap puzzles (8 workers x 600s)
  $PY src/tri_driver.py --mode best --only work/focus_ids.txt --secs 600 --jobs 8 --budget 1800 --variant-prob 0.5 --tag focal --extra "$LONGCFG" >> work/tri.log 2>&1
  # global long anneals: 12 workers x 600s
  $PY src/tri_driver.py --mode best --secs 600 --jobs 12 --budget 1800 --variant-prob 0.5 --tag long --extra "$LONGCFG" >> work/tri.log 2>&1
  # lineage walk over the big archive variants: 8 workers x 30s
  $PY src/tri_driver.py --mode lineage --secs 30 --jobs 8 --budget 300 --tag linwalk --extra "$LONGCFG" >> work/tri.log 2>&1
  # deep elfopt with kicks on 5 workers
  $PY src/driver.py --time 300 --jobs 5 --rounds 1 --bin bin/elfopt --extra "--eq 0.3 --deep 1 --pairs 1 --helpers 1 --kicks 2000 --kslack 2" --tag elflong >> work/elf.log 2>&1
  # breadth: short triwalk rounds + lineage walk on collected lineages
  $PY src/tri_driver.py --mode best --secs 20 --jobs 4 --budget 120 --tag tshort >> work/tri.log 2>&1
  $PY src/tri_driver.py --mode lineage --secs 20 --jobs 2 --budget 60 --tag t2 >> work/tri.log 2>&1
  echo "$(date +%H:%M:%S) cpu cycle done" >> work/fleet.log
done
