#!/bin/bash
cd /srv/workspace/santa-2026/search
export KAGGLE_CONFIG_DIR=/tmp/kgconf
PY=/tmp/santa_opt/bin/python
mkdir -p /tmp/kauto
REFS="ozertuu/santa-2026-open-frontier-lb-124-161 goodpjw2008/santa-2026-gap-guided-gpu-rebuild-lb-124-161 gamerdsinghvi/santa-2026-triwalk-live-annealing-lb-124-161 cosmorin/santa-2026-world-1-public-exact-124-161 sefacicek46/santa-2026-hyperwalk-pollard-rho-lb-124-161 sefacicek46/santa-2026-beam-dict-open-frontier-lb-124-161 boruikang/santa-2026-live-intel-frontier-lb-124-163"
while true; do
  for ref in $REFS; do
    out="/tmp/kauto/$(echo $ref | tr '/' '_')"
    mkdir -p "$out"
    timeout 60 /tmp/santa_opt/bin/kaggle kernels output "$ref" -p "$out" >/dev/null 2>&1
  done
  $PY - <<'PYEOF' >> work/automerge.log 2>&1
import sys, json, csv, os, glob, time
sys.path.insert(0,'src')
from elf import load_puzzles, read_submission, replay, best_lock
P=load_puzzles()
cur=read_submission('work/best.csv')
base=sum(len(v) for v in cur.values())
wins=0; variants=0; dirty=False
seen=set()
for l in open('work/archive.jsonl'):
    try: r=json.loads(l); seen.add((r['k'],json.dumps(r['p'],separators=(',',':'))))
    except Exception: pass
for f in sorted(glob.glob('/tmp/kauto/*/submission*.csv')):
    try: S=read_submission(f)
    except Exception: continue
    for pid,prog in S.items():
        if pid not in P: continue
        try: n=replay(P[pid],prog)
        except Exception: continue
        if n<len(cur[pid]):
            cur[pid]=prog; dirty=True; wins+=1
            print(f"[{time.strftime('%H:%M:%S')}] automerge WIN {pid} {n} from {os.path.basename(os.path.dirname(f))}", flush=True)
        elif n==len(cur[pid]) and prog!=cur[pid]:
            k2=(pid,json.dumps(prog,separators=(',',':')))
            if k2 not in seen:
                seen.add(k2)
                with open('work/archive.jsonl','a') as g:
                    g.write(json.dumps({"k":pid,"p":prog},separators=(',',':'))+"\n")
                variants+=1
if dirty:
    with best_lock():
        tmp='work/best.csv.auto'
        with open(tmp,'w',newline='') as fh:
            w=csv.writer(fh); w.writerow(['id','program'])
            for p2 in P: w.writerow([p2,json.dumps(cur[p2],separators=(',',':'))])
        os.replace(tmp,'work/best.csv')
        with open('work/history.csv','a') as g:
            g.write(f"{int(time.time())},automerge,{sum(len(v) for v in cur.values())}\n")
print(f"[{time.strftime('%H:%M:%S')}] automerge cycle: wins={wins} variants={variants} base={base}", flush=True)
PYEOF
  sleep 600
done
