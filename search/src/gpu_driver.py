"""GPU LNS fleet driver (P104-100): destroy/repair value cones with exact GPU MITM chains.
usage: python src/gpu_driver.py <secs_per_puzzle> <minutes> [--maxc 5] [--plateau 0.3] [--jobs 1]
Adapted from Ross Wade's gpu_lns.py (CC0); merges strictly-shorter programs into work/best.csv,
appends equal-length end states to work/archive.jsonl for plateau walking.
"""
import json, os, random, sys, time
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path[:0] = [ROOT + "/src"]
from elf import load_puzzles, read_submission, replay, best_lock
from gpu_mitm2 import GPUMITM2
import lns_gpu as G
import cupy as cp

secs, minutes = float(sys.argv[1]), float(sys.argv[2])
maxc = 5; plateau = 0.3; kmax = 3; maxshare = 6; minnodes = 0; maxnodes = 262
args = sys.argv[3:]
i = 0
while i < len(args):
    if args[i] == '--maxc': maxc = int(args[i+1]); i += 2
    elif args[i] == '--plateau': plateau = float(args[i+1]); i += 2
    elif args[i] == '--kmax': kmax = int(args[i+1]); i += 2
    elif args[i] == '--maxshare': maxshare = int(args[i+1]); i += 2
    elif args[i] == '--minnodes': minnodes = int(args[i+1]); i += 2
    elif args[i] == '--maxnodes': maxnodes = int(args[i+1]); i += 2
    else: i += 1

P = load_puzzles(); BEST = ROOT + "/work/best.csv"
rng = random.Random()
from safemitm import SafeMITM

solver = SafeMITM()
_b0 = read_submission(BEST)
import json as _json
_focal = {}
_fpath = ROOT + "/work/focal_gaps.json"
if os.path.exists(_fpath):
    _focal = _json.load(open(_fpath))
# gap-guided: focal puzzles drawn 6x per cycle, then by length
focal_ids = sorted(P, key=lambda k: (-_focal.get(k, 0), -len(_b0[k])))
ids = []
for k in focal_ids:
    if k in _focal: ids += [k] * 6
    else: ids.append(k)
alts = {}
arch = ROOT + "/work/archive.jsonl"
if os.path.exists(arch):
    for ln in open(arch):
        try: r = json.loads(ln)
        except Exception: continue
        if r.get("k") in P: alts.setdefault(r["k"], []).append(r["p"])
end = time.time() + minutes * 60
T = dict(it=0, acc=0, eq=0, gain=0, n=0)

def merge(k, prog):
    with best_lock():
        cur = read_submission(BEST)
        if len(prog) >= len(cur[k]): return 0
        g = len(cur[k]) - len(prog); cur[k] = prog
        tmp = BEST + ".gpu.tmp"; write_ok = True
        try:
            import csv as _csv
            with open(tmp, 'w', newline='') as f:
                w = _csv.writer(f); w.writerow(['id', 'program'])
                for pid in P: w.writerow([pid, json.dumps(cur[pid], separators=(',', ':'))])
            os.replace(tmp, BEST)
        except Exception:
            write_ok = False
        if write_ok:
            with open(ROOT + "/work/history.csv", "a") as f:
                f.write(f"{time.time():.0f},gpu_lns,{sum(len(v) for v in cur.values())}\n")
        return g

order = ids[:]
while time.time() < end:
    if not order: order = ids[:]; rng.shuffle(order)
    k = order.pop(0)
    print(f"[{time.strftime('%H:%M:%S')}] start {k}", flush=True)
    S = read_submission(BEST); p = P[k]; L0 = len(S[k])
    starts = [S[k]] + [v for v in alts.get(k, []) if len(v) == L0]
    prog0 = rng.choice(starts) if rng.random() < 0.5 else S[k]
    try: replay(p, prog0)
    except Exception: prog0 = S[k]
    nodes = G.to_nodes(dict(regs=p.registers, starts=list(p.starts), targets=sorted(set(p.targets)), limit=p.limit), prog0)
    if len(nodes) > maxnodes or len(nodes) < minnodes:
        print(f"[{time.strftime('%H:%M:%S')}] skip {k} nodes={len(nodes)} (too big for 8GB)", flush=True)
        continue
    print(f"[{time.strftime('%H:%M:%S')}] nodes={len(nodes)}", flush=True)
    best = L0; t0 = time.time(); it = acc = eq = g = 0
    try:
        while time.time() - t0 < secs:
            it += 1
            Pd = dict(regs=p.registers, starts=list(p.starts), targets=sorted(set(p.targets)), limit=p.limit)
            nn, d = G.lns_iteration(Pd, nodes, solver, rng, kmax=kmax, maxshare=maxshare, p_plateau=plateau, maxc=maxc)
            if nn is None: continue
            nodes = nn; acc += 1; eq += d == 0
            n = sum(1 for x in nodes if x[1] is not None)
            if n < best:
                prog = G.compile_nodes(Pd, nodes)
                if prog is not None:
                    prog = [list(x) for x in prog]
                    try:
                        if replay(p, prog) == len(prog) < best:
                            g += merge(k, prog); best = len(prog)
                    except Exception: pass
    except cp.cuda.memory.OutOfMemoryError:
        cp.get_default_memory_pool().free_all_blocks()
    except Exception as e:
        print(f"[gpu] {k} err {type(e).__name__}: {e}", flush=True)
    for a, b in zip(("it", "acc", "eq", "gain", "n"), (it, acc, eq, g, 1)): T[a] += b
    cp.get_default_memory_pool().free_all_blocks()
    if best == L0 and acc:
        with open(arch, "a") as f:
            f.write(json.dumps({"k": k, "p": [list(x) for x in G.compile_nodes(dict(regs=p.registers, starts=list(p.starts), targets=sorted(set(p.targets)), limit=p.limit), nodes) or []]}, separators=(",", ":")) + "\n")
    print(f"[{time.strftime('%H:%M:%S')}] gpu_lns {k} {L0}->{best} iters={it} acc={acc} eq={eq} gain={g} | run puzzles={T['n']} iters={T['it']} gain={T['gain']}", flush=True)
