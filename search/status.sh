#!/bin/bash
cd /srv/workspace/santa-2026/search
echo "== best.csv total:"
/tmp/santa_opt/bin/python - <<'PY'
import csv, json
r=list(csv.DictReader(open('work/best.csv')))
print(sum(len(json.loads(x['program'])) for x in r), "programs", len(r))
PY
echo "== tri gains (last 200 stats rows):"
tail -200 work/tri_stats.csv | awk -F, '$7>$8{g+=$7-$8; n++} END{print "improved:",n,"saved:",g}'
echo "== gpu gains:"
grep -c "gain=[1-9]" work/gpu.log 2>/dev/null || echo 0
tail -3 work/gpu.log
echo "== history tail:"
tail -3 work/history.csv 2>/dev/null
echo "== harvest log:"
tail -2 work/harvest.log 2>/dev/null
