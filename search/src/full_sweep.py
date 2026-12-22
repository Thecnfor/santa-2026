"""Download outputs of ALL santa-2026 kernels and merge any strictly-shorter valid program."""
import json, os, glob, sys, csv, subprocess, time
from concurrent.futures import ThreadPoolExecutor
ROOT='/srv/workspace/santa-2026/search'
sys.path.insert(0,ROOT+'/src')
from elf import load_puzzles, read_submission, replay, best_lock
os.environ['KAGGLE_CONFIG_DIR']='/tmp/kgconf'
refs=json.load(open('/tmp/all_kernels.json'))
outdir='/tmp/kalls'; os.makedirs(outdir, exist_ok=True)
def fetch(ref):
    d=os.path.join(outdir, ref.replace('/','_'))
    if glob.glob(d+'/submission*.csv'): return ref
    os.makedirs(d, exist_ok=True)
    try:
        subprocess.run(['/tmp/santa_opt/bin/kaggle','kernels','output',ref,'-p',d],
                       capture_output=True, timeout=90)
    except Exception: pass
    return ref
t0=time.time()
with ThreadPoolExecutor(4) as ex:
    for i,ref in enumerate(ex.map(fetch, refs)):
        if i%50==0: print(f"fetched {i}/{len(refs)} {time.time()-t0:.0f}s", flush=True)
P=load_puzzles()
files=sorted(glob.glob(outdir+'/*/submission*.csv'))
print("submission files:", len(files), flush=True)
with best_lock():
    cur=read_submission(ROOT+'/work/best.csv')
    base=sum(len(v) for v in cur.values()); wins=0; variants=0; dirty=False
    seen=set()
    for l in open(ROOT+'/work/archive.jsonl'):
        try: r=json.loads(l); seen.add((r['k'],json.dumps(r['p'],separators=(',',':'))))
        except Exception: pass
    for f in files:
        try: S=read_submission(f)
        except Exception: continue
        for pid,prog in S.items():
            if pid not in P: continue
            try: n=replay(P[pid],prog)
            except Exception: continue
            if n<len(cur[pid]):
                cur[pid]=prog; wins+=1; dirty=True
                print("WIN", pid, n, f, flush=True)
            elif n==len(cur[pid]) and prog!=cur[pid]:
                key=(pid,json.dumps(prog,separators=(',',':')))
                if key not in seen:
                    seen.add(key)
                    with open(ROOT+'/work/archive.jsonl','a') as g:
                        g.write(json.dumps({"k":pid,"p":prog},separators=(',',':'))+'\n')
                    variants+=1
    if dirty:
        tmp=ROOT+'/work/best.csv.all'
        with open(tmp,'w',newline='') as fh:
            w=csv.writer(fh); w.writerow(['id','program'])
            for p2 in P: w.writerow([p2,json.dumps(cur[p2],separators=(',',':'))])
        os.replace(tmp,ROOT+'/work/best.csv')
        with open(ROOT+'/work/history.csv','a') as g:
            g.write(f"{time.time():.0f},full_sweep,{sum(len(v) for v in cur.values())}\n")
    print(f"full_sweep: base {base} wins={wins} variants={variants} now={sum(len(v) for v in cur.values())}", flush=True)
