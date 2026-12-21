#!/bin/bash
cd /srv/workspace/santa-2026/search
PY=/tmp/santa_opt/bin/python
while true; do
  # snapshot current best and pool for the Rust engines
  $PY - <<'PYEOF'
import csv, json
r=list(csv.DictReader(open('work/best.csv')))
with open('work/repo_in.csv','w',newline='') as f:
    w=csv.writer(f); w.writerow(['id','program'])
    for x in r: w.writerow([x['id'],x['program']])
d={}
for l in open('work/pool.jsonl'):
    try: rr=json.loads(l)
    except Exception: continue
    print_pid=rr['k']
    d.setdefault(print_pid,[])
    if len(d[print_pid])<16: d[print_pid].append(rr['p'])
json.dump(d, open('work/repo_pool.json','w'), separators=(',',':'))
PYEOF
  IDS=$(paste -sd, work/focus_ids.txt)
  cd /srv/workspace/santa-2026/search
  /srv/workspace/santa-2026/target/release/santa \
    --puzzles /srv/workspace/santa-2026/data/raw/puzzles.csv \
    --families /srv/workspace/santa-2026/data/meta/families.csv \
    --bks work/repo_in.csv \
    --pool-out work/repo_pool.json \
    optimize --only "$IDS" --budget-secs 45 --threads 4 --seed $RANDOM >> work/rust.log 2>&1
  $PY - <<'PYEOF' >> work/rust.log 2>&1
import sys, json, csv, os
sys.path.insert(0,'src')
from elf import load_puzzles, read_submission, replay, best_lock
P=load_puzzles()
with best_lock():
    best=read_submission('work/best.csv')
    try: S=read_submission('work/repo_in.csv')
    except Exception: S={}
    wins=0
    for pid,prog in S.items():
        if pid not in P: continue
        try: n=replay(P[pid],prog)
        except Exception: continue
        if n<len(best[pid]):
            best[pid]=prog; wins+=1
            print(f"rust WIN {pid} {n}", flush=True)
    tmp='work/best.csv.rust'
    with open(tmp,'w',newline='') as fh:
        w=csv.writer(fh); w.writerow(['id','program'])
        for p2 in P: w.writerow([p2,json.dumps(best[p2],separators=(',',':'))])
    os.replace(tmp,'work/best.csv')
print("rust lane done wins=",wins)
PYEOF
  sleep 30
done
