#!/bin/bash
cd /srv/workspace/santa-2026/search
PY=/tmp/santa_opt/bin/python
while true; do
  $PY -u src/gpu_driver.py 45 3600 --kmax 6 --maxshare 8 --plateau 0.5 --maxc 5 --minnodes 0 --maxnodes 160 >> work/gpu2.log 2>&1
  sleep 2
done
