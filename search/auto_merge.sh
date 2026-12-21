#!/bin/bash
cd /srv/workspace/santa-2026/search
export KAGGLE_CONFIG_DIR=/tmp/kgconf
PY=/tmp/santa_opt/bin/python
mkdir -p /tmp/kauto
while true; do
  $PY - <<'PYEOF' >> work/automerge.log 2>&1
import kaggle, json, subprocess, os, glob, sys, csv, time
sys.path.insert(0,'src')
from elf import load_puzzles, read_submission, replay, best_lock
api=kaggle.KaggleApi(); api.authenticate()
ks=api.kernels_list(competition='santa-2026', sort_by='dateRun', page_size=25)
outdir='/tmp/kauto'; os.makedirs(outdir, exist_ok=True)
for k in ks:
    ref=k.ref; d=os.path.join(outdir, ref.replace('/','_'))
    os.makedirs(d, exist_ok=True)
    try: subprocess.run(['/tmp/santa_opt/bin/kaggle','kernels','output',ref,'-p',d], capture_output=True, timeout=60)
    except Exception: pass
# also refresh updated program datasets
for dref in ['goodpjw2008/santa-2026-dag-lns-programs','viktorbarbarich/santa-2026-value-graph-lns-programs','ghazarosbarseghyan91/santa-2026-program-pool','ozertuu/santa-2026-sota-portfolio-programs','ishankarnick/santa-2026-frontier-programs','sefacicek46/santa-2026-hyperwalk-programs-127988','alexchilton/santa-2026-rudolph-programs']:
    dd='/tmp/kda/'+dref.replace('/','_')
    try:
        if not os.path.exists(dd):
            subprocess.run(['/tmp/santa_opt/bin/kaggle','datasets','download',dref,'-p',dd,'--unzip'], capture_output=True, timeout=120)
    except Exception: pass
P=load_puzzles()
with best_lock():
    cur=read_submission('work/best.csv')
    base=sum(len(v) for v in cur.values()); wins=0; variants=0; dirty=False
    seen=set()
    for l in open('work/archive.jsonl'):
        try: r=json.loads(l); seen.add((r['k'],json.dumps(r['p'],separators=(',',':'))))
        except Exception: pass
    cand_files=sorted(glob.glob(outdir+'/*/submission*.csv'))+sorted(glob.glob('/tmp/kda/*/*.csv'))
    for f in cand_files:
        try: S=read_submission(f)
        except Exception:
            try: rows=list(csv.DictReader(open(f)))
            except Exception: continue
            S={}
            for row in rows:
                pid=row.get('id')
                if not pid: continue
                for col in ('program','program_after','best_program','prog'):
                    if col in row and row[col]:
                        try: S[pid]=json.loads(row[col]); break
                        except Exception: pass
        for pid,prog in S.items():
            if pid not in P: continue
            try: n=replay(P[pid],prog)
            except Exception: continue
            if n<len(cur[pid]):
                cur[pid]=prog; wins+=1; dirty=True
                print(f"[{time.strftime('%H:%M:%S')}] WIN {pid} {n} from {f.split('/')[-2]}", flush=True)
            elif n==len(cur[pid]) and prog!=cur[pid]:
                key=(pid,json.dumps(prog,separators=(',',':')))
                if key not in seen:
                    seen.add(key)
                    with open('work/archive.jsonl','a') as g:
                        g.write(json.dumps({"k":pid,"p":prog},separators=(',',':'))+'\n')
                    variants+=1
    if dirty:
        tmp='work/best.csv.auto'
        with open(tmp,'w',newline='') as fh:
            w=csv.writer(fh); w.writerow(['id','program'])
            for p2 in P: w.writerow([p2,json.dumps(cur[p2],separators=(',',':'))])
        os.replace(tmp,'work/best.csv')
        with open('work/history.csv','a') as g:
            g.write(f"{int(time.time())},automerge,{sum(len(v) for v in cur.values())}\n")
print(f"[{time.strftime('%H:%M:%S')}] automerge sweep: wins={wins} variants={variants} base={base}", flush=True)
PYEOF
  sleep 600
done
