#!/bin/bash
cd /srv/workspace/santa-2026/search
while true; do
  {
    echo "=== $(date '+%F %T') ==="
    tail -3 work/history.csv
    echo "fleet procs: $(ps aux | grep -cE '[t]riwalk|[e]lfopt|[g]pu_driver|[s]anta.*optimize')"
    echo "tri improved (all): $(awk -F, '$7>$8 {n++; g+=$7-$8} END {print n+0, g+0}' work/tri_stats.csv)"
    echo "gpu strict gains: $(grep -c 'gain=[1-9]' work/gpu.log)"
    echo "rust wins: $(grep -c 'rust WIN' work/rust.log 2>/dev/null)"
    echo "automerge: $(tail -1 work/automerge.log 2>/dev/null)"
    echo "repo bks: $(python3 -c "
import csv,json
r=list(csv.DictReader(open('/srv/workspace/santa-2026/data/bks/best_submission.csv')))
print(sum(len(json.loads(x['program'])) for x in r))")"
  } >> work/watch.log
  sleep 900
done
