#!/bin/bash
cd /srv/workspace/santa-2026/search
PY=/tmp/santa_opt/bin/python
while true; do
  $PY -u src/gpu_driver.py 90 3600 --kmax 6 --maxshare 8 --plateau 0.5 --maxc 5 >> work/gpu.log 2>&1
  echo "$(date +%H:%M:%S) gpu restart" >> work/fleet.log
  sleep 2
done
