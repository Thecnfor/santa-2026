#!/bin/bash
cd /srv/workspace/santa-2026/search
PY=/tmp/santa_opt/bin/python
while true; do
  $PY -u src/co_beam_driver.py 8 3600 >> work/cobeam.log 2>&1
done
