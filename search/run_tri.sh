#!/bin/bash
cd /srv/workspace/santa-2026/search
PY=/tmp/santa_opt/bin/python
while true; do
  $PY src/tri_driver.py --mode best --secs 20 --jobs 20 --budget 600 --tag t1 >> work/tri.log 2>&1
  $PY src/tri_driver.py --mode lineage --secs 20 --jobs 3 --budget 120 --tag t1 >> work/tri.log 2>&1
  echo "$(date +%H:%M:%S) cycle done $(tail -1 work/tri.log)" >> work/fleet.log
done
