"""
lns_gpu.py — large-neighbourhood search driven by an exact chain solver (GPU meet-in-the-middle, gpu_mitm2.GPUMITM2).

Program model: value DAG. A move destroys a small set D of interdependent targets together with every value that only
D uses, then rebuilds D greedily (cheapest target first) with exact shortest chains from the remaining values; the
rebuilt program is register-allocated (48 registers) and replayed exactly. Strictly shorter programs are kept; equal
length rebuilds are accepted with probability p_plateau to walk across plateaus.
"""
import random, time

OPF = {'+': lambda a, b: a + b, '-': lambda a, b: a - b, '*': lambda a, b: a * b, '/': lambda a, b: a // b}


def replay(P, prog):
    R = P['regs']; regs = list(P['starts']) + [None] * (R - len(P['starts'])); L = P['limit']
    need = set(P['targets']) - set(P['starts'])
    if len(prog) > 4096: raise ValueError('too long')
    for k, (op, i, j, d) in enumerate(prog):
        if not (0 <= i < R and 0 <= j < R and 0 <= d < R): raise ValueError('reg')
        a, b = regs[i], regs[j]
        if a is None or b is None: raise ValueError('empty')
        if op == '/' and (b == 0 or a % b): raise ValueError('div')
        v = OPF[op](a, b)
        if not 1 <= v <= L: raise ValueError('range')
        regs[d] = v; need.discard(v)
    if need: raise ValueError('missing')
    return len(prog)


def to_nodes(P, prog):
    """program -> list of (value, op, a_idx, b_idx); starts first (op None); dedupe + dead code elimination"""
    nodes = []; idx = {}; reg = [None] * P['regs']
    for i, s in enumerate(P['starts']):
        if s not in idx: idx[s] = len(nodes); nodes.append((s, None, -1, -1))
        reg[i] = idx[s]
    for op, i, j, d in prog:
        a, b = reg[i], reg[j]; v = OPF[op](nodes[a][0], nodes[b][0])
        if v in idx: reg[d] = idx[v]; continue
        idx[v] = len(nodes); reg[d] = len(nodes); nodes.append((v, op, a, b))
    T = set(P['targets']); keep = [False] * len(nodes); st = [k for k, x in enumerate(nodes) if x[0] in T]
    while st:
        k = st.pop()
        if keep[k]: continue
        keep[k] = True
        if nodes[k][1] is not None: st += [nodes[k][2], nodes[k][3]]
    remap = {}; out = []
    for k, x in enumerate(nodes):
        if x[1] is None or keep[k]:
            v, op, a, b = x
            if op is not None: a, b = remap[a], remap[b]
            remap[k] = len(out); out.append((v, op, a, b))
    return out


def schedule(nodes):
    """greedy list scheduling that prefers instructions freeing registers; returns reordered node list"""
    n = len(nodes); users = [[] for _ in range(n)]; indeg = [0] * n
    for k, (v, op, a, b) in enumerate(nodes):
        if op is None: continue
        users[a].append(k)
        if b != a: users[b].append(k)
        indeg[k] = 1 if a == b else 2
    rem = [len(u) for u in users]; order = [k for k in range(n) if nodes[k][1] is None]; ready = set()
    for k in order:
        for u in users[k]:
            indeg[u] -= 1
            if indeg[u] == 0: ready.add(u)
    while ready:
        best = max(ready, key=lambda u: ((rem[nodes[u][2]] == 1) + (nodes[u][3] != nodes[u][2] and rem[nodes[u][3]] == 1), -u))
        ready.discard(best); order.append(best)
        a, b = nodes[best][2], nodes[best][3]; rem[a] -= 1
        if b != a: rem[b] -= 1
        for u in users[best]:
            indeg[u] -= 1
            if indeg[u] == 0: ready.add(u)
    pos = {k: i for i, k in enumerate(order)}; out = []
    for k in order:
        v, op, a, b = nodes[k]
        out.append((v, op, pos[a], pos[b]) if op is not None else (v, op, -1, -1))
    return out


def allocate(P, nodes):
    """register allocation for a topological node list; None if more than P['regs'] values are live"""
    n = len(nodes); last = [-1] * n
    for k, (v, op, a, b) in enumerate(nodes):
        if op is not None: last[a] = k; last[b] = k
    regof = [-1] * n; busy = [False] * P['regs']; prog = []
    sreg = {}
    for i, s in enumerate(P['starts']): sreg.setdefault(s, i)
    for k, (v, op, a, b) in enumerate(nodes):
        if op is None:
            regof[k] = sreg[v]
            if last[k] >= 0: busy[regof[k]] = True
    for k, (v, op, a, b) in enumerate(nodes):
        if op is None: continue
        ra, rb = regof[a], regof[b]
        if last[a] == k: busy[ra] = False
        if last[b] == k: busy[rb] = False
        d = next((r for r in range(P['regs']) if not busy[r]), None)
        if d is None: return None
        prog.append([op, ra, rb, d]); regof[k] = d
        if last[k] > k: busy[d] = True
    return prog


def compile_nodes(P, nodes):
    prog = allocate(P, nodes)
    if prog is None: prog = allocate(P, schedule(nodes))
    if prog is None: return None
    try: replay(P, prog)
    except ValueError: return None
    return prog


def cones(P, nodes):
    vi = {x[0]: k for k, x in enumerate(nodes)}
    tn = sorted({vi[t] for t in P['targets'] if t in vi and nodes[vi[t]][1] is not None})
    cs = []
    for t in tn:
        seen = set(); st = [t]
        while st:
            k = st.pop()
            if k in seen or nodes[k][1] is None: continue
            seen.add(k); st += [nodes[k][2], nodes[k][3]]
        cs.append(seen)
    return tn, cs


def lns_iteration(P, nodes, solver, rng, kmax=3, maxshare=6, p_plateau=0.3, maxc=5):
    """one destroy/repair move; returns (new_nodes, delta) or (None, 0)"""
    tn, cs = cones(P, nodes)
    nt = len(tn)
    if nt < 1: return None, 0
    use = {}
    for c in cs:
        for k in c: use[k] = use.get(k, 0) + 1
    t1 = rng.randrange(nt); D = {t1}
    want = 1 + rng.randrange(kmax)
    c1 = {k for k in cs[t1] if use[k] <= maxshare}
    cand = [t for t in range(nt) if t != t1 and c1 & cs[t]]
    rng.shuffle(cand)
    for t in cand[:want - 1]: D.add(t)
    keep = set(k for k, x in enumerate(nodes) if x[1] is None)
    for t in range(nt):
        if t not in D: keep |= cs[t]
    cur = sum(1 for x in nodes if x[1] is not None)
    kept_len = sum(1 for k in keep if nodes[k][1] is not None)
    removed = cur - kept_len
    if removed <= 1: return None, 0
    todo = [nodes[tn[t]][0] for t in D if tn[t] not in keep]
    if not todo: return None, 0
    kept = [nodes[k] for k in sorted(keep)]
    # remap kept indices
    order = sorted(keep); pos = {k: i for i, k in enumerate(order)}
    newn = []
    for k in order:
        v, op, a, b = nodes[k]
        newn.append((v, op, pos[a], pos[b]) if op is not None else (v, op, -1, -1))
    vidx = {x[0]: i for i, x in enumerate(newn)}
    added = 0
    plateau = rng.random() < p_plateau
    allowed = removed if plateau else removed - 1
    while todo:
        solver.build([x[0] for x in newn], P['limit'])
        best = None
        rng.shuffle(todo)
        budget = min(maxc, allowed - added - (len(todo) - 1))
        if budget < 1: return None, 0
        for T in todo:
            c, steps = solver.solve(T, maxc=budget)
            if c is not None and (best is None or c < best[0]):
                best = (c, T, steps)
                if c <= 1: break
        if best is None: return None, 0
        c, T, steps = best
        for v, op, a, b in steps:
            if v in vidx: continue
            newn.append((v, op, vidx[a], vidx[b])); vidx[v] = len(newn) - 1; added += 1
        todo = [t for t in todo if t not in vidx]
        if added > allowed: return None, 0
    if added > allowed: return None, 0
    prog = compile_nodes(P, newn)
    if prog is None: return None, 0
    return to_nodes(P, prog), removed - added


class CPUSolver:
    """tiny CPU stand-in (costs <= 2) for testing the plumbing locally"""
    def build(self, pool, L):
        self.L = L; self.pool = sorted(set(pool)); ps = set(self.pool); self.r1 = {}
        for i, a in enumerate(self.pool):
            for b in self.pool[:i + 1]:
                for op, x, y in (('+', a, b), ('*', a, b), ('-', max(a, b), min(a, b)), ('/', a, b), ('/', b, a)):
                    if op == '/' and (y == 0 or x % y): continue
                    v = OPF[op](x, y)
                    if 1 <= v <= L and v not in ps and v not in self.r1: self.r1[v] = (op, x, y)
        self.ps = ps
    def solve(self, T, maxc=5):
        if T in self.ps: return 0, []
        if T in self.r1: op, a, b = self.r1[T]; return 1, [(T, op, a, b)]
        if maxc >= 2:
            for p in self.pool:
                for op, x in (('+', T - p), ('-', T + p), ('*', T // p if p > 1 and T % p == 0 else 0)):
                    if x in self.r1:
                        o2, a, b = self.r1[x]
                        rec = {'+': ('+', x, p), '-': ('-', x, p), '*': ('*', x, p)}[op]
                        return 2, [(x, o2, a, b), (T,) + rec]
        return None, None
