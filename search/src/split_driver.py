"""split_driver.py — GPU per-value deep rebuild (goodpjw2008-style (2,2) split move).

For each value X with private cone >= mincone: build MITM tables from pool WITHOUT
X's private cone (so witnesses cannot use dropped values), find X = ... with <=5 fresh
values, drop X's private cone, rebuild & schedule, merge strictly shorter programs.
usage: python src/split_driver.py <secs_per_puzzle> <minutes> [--mincone 3]
"""
import json, os, random, sys, time
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path[:0] = [ROOT + "/src"]
from elf import load_puzzles, read_submission, replay, best_lock
from safemitm import SafeMITM
from gpu_split import SplitSearch, apply_host
import lns_gpu as G
import cupy as cp

secs = float(sys.argv[1]); minutes = float(sys.argv[2])
mincone = 3; only_ids = []
args = sys.argv[3:]
i = 0
while i < len(args):
    if args[i] == '--mincone': mincone = int(args[i+1]); i += 2
    elif args[i] == '--only': only_ids = args[i+1].split(','); i += 2
    else: i += 1

P = load_puzzles(); BEST = ROOT + "/work/best.csv"
_b0 = read_submission(BEST)
focal = {}
if os.path.exists(ROOT + "/work/focal_gaps.json"):
    focal = json.load(open(ROOT + "/work/focal_gaps.json"))
order = sorted(P, key=lambda k: (-focal.get(k, 0), -len(_b0[k])))
ids = []
if only_ids: ids = only_ids
else:
    for k in order:
        if k in focal: ids += [k] * 6
        else: ids.append(k)

end = time.time() + minutes * 60
T = dict(puz=0, moves=0, gain=0)

def merge(k, prog):
    with best_lock():
        cur = read_submission(BEST)
        if len(prog) >= len(cur[k]): return 0
        g = len(cur[k]) - len(prog); cur[k] = prog
        import csv as _csv
        tmp = BEST + ".split.tmp"
        with open(tmp, 'w', newline='') as f:
            w = _csv.writer(f); w.writerow(['id', 'program'])
            for pid in P: w.writerow([pid, json.dumps(cur[pid], separators=(',', ':'))])
        os.replace(tmp, BEST)
        with open(ROOT + "/work/history.csv", "a") as f:
            f.write(f"{time.time():.0f},gpu_split,{sum(len(v) for v in cur.values())}\n")
        return g

def private_cones(nodes):
    """node index -> set of node indices that exist only for it (incl itself).
    Fixpoint: v is private to X's subtree if all its consumers are inside subtree(X)."""
    n = len(nodes)
    consumers = [set() for _ in range(n)]
    for k, (v, op, a, b) in enumerate(nodes):
        if op is None: continue
        consumers[a].add(k)
        if b != a: consumers[b].add(k)
    anc = [None] * n
    def ancestors(k):
        if anc[k] is not None: return anc[k]
        seen = set(); st = [k]
        while st:
            y = st.pop()
            if y in seen or nodes[y][1] is None: continue
            seen.add(y)
            st.extend([nodes[y][2], nodes[y][3]])
        anc[k] = seen; return seen
    cones = {}
    for k in range(n):
        if nodes[k][1] is None: continue
        sub = ancestors(k) | {k}
        priv = {y for y in sub if consumers[y] <= sub}
        # closure: also drop any private value whose consumers are all dropped or k? Not needed:
        # priv by definition only used inside sub; consumers inside sub may be kept (shared ancestors).
        # Fixpoint to ensure dropped set is closed downwards (no kept node uses a dropped one).
        drop = set(priv); ch = True
        while ch:
            ch = False
            for y in list(drop):
                if y == k: continue
                if any(c != k and c not in drop for c in consumers[y]):
                    drop.discard(y); ch = True
        cones[k] = drop
    return cones, consumers

def compile_order(Pd, nodes, X, steps, drop_idx):
    """Order-based rebuild: original emission order minus dropped, steps+X block inserted at X's
    old position, operands of the block that are emitted later pulled recursively earlier.
    Then greedy 48-register allocation (lns_gpu.allocate)."""
    n = len(nodes)
    vals = [x[0] for x in nodes]
    dropped_vals = {nodes[y][0] for y in drop_idx}
    val2node = {vals[i]: i for i in range(n)}
    starts = {vals[i] for i in range(n) if nodes[i][1] is None}
    # base order: node indices topologically valid? to_nodes returns program order = topo order
    keep_idx = [i for i in range(n) if i not in drop_idx and i != X]
    base = [vals[i] for i in keep_idx]
    xpos = sum(1 for i in keep_idx if i < X)
    step_ops = {s[0]: (s[2], s[3]) for s in steps}
    xv = vals[X]
    pos = {v: i for i, v in enumerate(base)}
    # derivations by value (original nodes + steps)
    deriv = {}
    for i, (v, op, a, b) in enumerate(nodes):
        if op is not None: deriv[v] = (op, vals[a], vals[b])
    for s in steps: deriv[s[0]] = (s[1], s[2], s[3])
    # collect operands of block that live after xpos -> pull recursively
    pulled = set()
    check = list(step_ops.keys()) + [xv]
    seen_nodes = set()
    while check:
        v = check.pop()
        if v in seen_nodes: continue
        seen_nodes.add(v)
        if v not in deriv: continue
        op, a, b = deriv[v]
        for o in (a, b):
            if o in dropped_vals: return None
            if o in step_ops or o == xv: continue   # inside block
            if o in pulled: continue
            if o not in pos:
                # operand is a start value (always available) or missing
                if o in starts: continue
                return None
            if pos[o] >= xpos:
                pulled.add(o); check.append(o)
    def emit_pulled(v, out, done):
        if v in done: return
        done.add(v)
        if v in deriv:
            op, a, b = deriv[v]
            for o in (a, b):
                if o in pulled: emit_pulled(o, out, done)
        out.append(v)
    pulled_ord = []; done = set()
    for v in sorted(pulled, key=lambda v: pos[v]):
        emit_pulled(v, pulled_ord, done)
    order_vals = [v for v in base if v not in pulled]
    order_vals = order_vals[:xpos] + pulled_ord + [s[0] for s in steps] + order_vals[xpos:]
    # build node list
    newn = []; vidx = {}
    for v in order_vals:
        if v in vidx:
            # dedupe: if a step output equals existing kept value, keep old derivation (skip step)
            continue
        if v in starts:
            vidx[v] = len(newn); newn.append((v, None, -1, -1))
        else:
            op, a, b = deriv[v]
            if a not in vidx or b not in vidx: return None
            vidx[v] = len(newn); newn.append((v, op, vidx[a], vidx[b]))
    if len(newn) != len(set(order_vals)): return None
    prog = G.compile_nodes(Pd, newn)
    return prog

ids_seq = ids[:]
rng = random.Random()
while time.time() < end:
    if not ids_seq: ids_seq = ids[:]; rng.shuffle(ids_seq)
    k = ids_seq.pop(0)
    t0 = time.time()
    with best_lock():
        S = read_submission(BEST)
    p = P[k]; prog0 = S[k]
    Pd = dict(regs=p.registers, starts=list(p.starts), targets=sorted(set(p.targets)), limit=p.limit)
    try: replay(p, prog0)
    except Exception: continue
    nodes = G.to_nodes(Pd, prog0)
    if len(nodes) > 258: continue
    cones, consumers = private_cones(nodes)
    cands = sorted(((len(c), idx) for idx, c in cones.items() if len(c) >= mincone), reverse=True)
    if not cands: continue
    pool_set = {x[0] for x in nodes}
    nMoves = 0; gain = 0
    for cone_size, X in cands:
        if time.time() - t0 > secs: break
        Xv = nodes[X][0]
        cone = cones[X]
        cone_vals = {nodes[y][0] for y in cone}
        # descendants of X: values whose derivation depends on X (cannot be operands of X's rebuild)
        desc = set(); st = [X]
        while st:
            y = st.pop()
            for c in consumers[y]:
                if c not in desc: desc.add(c); st.append(c)
        desc_vals = {nodes[y][0] for y in desc} | {Xv}
        pool_X = [x[0] for x in nodes if x[0] not in cone_vals and x[0] not in desc_vals]
        try:
            mitm = SafeMITM(); mitm.build(pool_X, p.limit)
        except MemoryError:
            cp.get_default_memory_pool().free_all_blocks(); continue
        ss = SplitSearch(mitm)
        poolX_set = set(pool_X)
        best = None
        for steps in ss.witnesses(Xv):
            ok = True; have = set(poolX_set)
            for v, op, a, b in steps:
                if a not in have or b not in have: ok = False; break
                if apply_host(op, a, b, p.limit) != v: ok = False; break
                have.add(v)
            if not ok or not steps or steps[-1][0] != Xv: continue
            newvals = {v for v, op, a, b in steps} - poolX_set
            sav = len(cone_vals) - len(newvals)
            if sav >= 1 and (best is None or sav > best[0]): best = (sav, steps, newvals)
        if best is None: continue
        sav, steps, newvals = best
        prog = compile_order(Pd, nodes, X, steps, cone)
        if prog is None: continue
        prog = [list(x) for x in prog]
        try: nlen = replay(p, prog)
        except Exception: continue
        if nlen < len(S[k]):
            g = merge(k, prog)
            if g:
                gain += g; nMoves += 1
                S = read_submission(BEST)
                print(f"[{time.strftime('%H:%M:%S')}] split {k} -{g} (cone {cone_size} new {len(newvals)})", flush=True)
    cp.get_default_memory_pool().free_all_blocks()
    T['puz'] += 1; T['moves'] += nMoves; T['gain'] += gain
    print(f"[{time.strftime('%H:%M:%S')}] split done {k} len={len(S.get(k, prog0))} moves={nMoves} gain={gain} cands={len(cands)} {time.time()-t0:.0f}s | puzzles={T['puz']} moves={T['moves']} gain={T['gain']}", flush=True)
