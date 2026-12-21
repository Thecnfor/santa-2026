"""gpu_split.py — exhaustive per-value deep-rebuild search on GPU (multi-witness MITM).

For each value X of a program: find X = d1 o d2 (d1,d2 up to 2 steps from the surviving pool)
or X = A o p (A in R2), such that X's private chain can be dropped and rebuilt with fewer
instructions. Kernels report up to W witnesses per query; host validates trees (no circular
use of X's private cone), computes net savings, and applies the best moves.

Reuses table build from gpu_mitm2.GPUMITM2 (CC0, Ross Wade); witness kernels added here.
"""
import numpy as np

CUDA_SRC = r'''
typedef unsigned long long u64;
__device__ __forceinline__ u64 mix64(u64 x) { x ^= x >> 30; x *= 0xbf58476d1ce4e5b9ULL; x ^= x >> 27; x *= 0x94d049bb133111ebULL; return x ^ (x >> 31); }
__device__ __forceinline__ long long ht_find(const u64* __restrict__ keys, u64 mask, u64 v) {
    u64 h = mix64(v) & mask;
    for (int p = 0; p < 256; p++) { u64 s = (h + p) & mask; u64 k = keys[s]; if (k == v) return (long long)s; if (k == 0ULL) return -1; }
    return -1;
}
__device__ __forceinline__ u64 inv1(u64 T, u64 p, u64 L, int k) {
    switch (k) {
        case 0: return T > p ? T - p : 0ULL;
        case 1: { u64 x = T + p; return (x >= T && x <= L) ? x : 0ULL; }
        case 2: return p > T ? p - T : 0ULL;
        case 3: return (p > 1ULL && T % p == 0ULL) ? T / p : 0ULL;
        case 4: { if (p <= 1ULL || __umul64hi(T, p)) return 0ULL; u64 x = T * p; return x <= L ? x : 0ULL; }
        default: return (p > T && p % T == 0ULL) ? p / T : 0ULL;
    }
}
// store witness (q, partner_idx, code) if slot available: wit[q*W*2 + 2*w] = partner_idx, +1 = code; cnt[q] = used
__device__ __forceinline__ void wit_store(unsigned int* cnt, long long* wit, int W, int q, long long p_idx, int code) {
    unsigned int w = atomicAdd(&cnt[q], 1u);
    if (w < (unsigned int)W) { wit[(size_t)q * W * 2 + 2 * w] = p_idx; wit[(size_t)q * W * 2 + 2 * w + 1] = code; }
}
// A = inv1(qv[q], pool[j], k) in keys (R2) but not in pool: shape 3a partner (pool side)
extern "C" __global__ void pool_into_multi(const u64* __restrict__ qv, int nq, const u64* __restrict__ pool, int m, u64 L,
                                           const u64* __restrict__ keys, u64 mask, const u64* __restrict__ pk, u64 pmask,
                                           unsigned int* cnt, long long* wit, int W) {
    long long tid = blockIdx.x * (long long)blockDim.x + threadIdx.x;
    if (tid >= (long long)nq * m * 6) return;
    int k = tid % 6; long long r = tid / 6; int j = r % m; int q = r / m;
    if (cnt[q] >= (unsigned int)W) return;
    u64 A = inv1(qv[q], pool[j], L, k); if (A == 0ULL) return;
    if (ht_find(pk, pmask, A) >= 0) return;
    if (ht_find(keys, mask, A) >= 0) wit_store(cnt, wit, W, q, j, k);
}
// A = inv1(qv[q], lst[t], k) in keys but not in pool: shapes 3b/4b/5c (list side)
extern "C" __global__ void list_into_multi(const u64* __restrict__ qv, int nq, const u64* __restrict__ lst, long long nl, u64 L,
                                           const u64* __restrict__ keys, u64 mask, const u64* __restrict__ pk, u64 pmask,
                                           unsigned int* cnt, long long* wit, int W) {
    long long tid = blockIdx.x * (long long)blockDim.x + threadIdx.x;
    if (tid >= (long long)nq * nl * 6) return;
    int k = tid % 6; long long r = tid / 6; int t = (int)(r % nl); int q = (int)(r / nl);
    if (cnt[q] >= (unsigned int)W) return;
    u64 x = lst[t]; if (x == 0ULL) return;
    if (ht_find(pk, pmask, x) >= 0) return;
    u64 A = inv1(qv[q], x, L, k); if (A == 0ULL || A == x) return;
    if (ht_find(pk, pmask, A) >= 0) return;
    if (ht_find(keys, mask, A) >= 0) wit_store(cnt, wit, W, q, t, k);
}
'''
OPS = ['+', '-', '*', '/']

def inv_host(T, p, L, k):
    if k == 0: return T - p if T > p else 0
    if k == 1: x = T + p; return x if x <= L else 0
    if k == 2: return p - T if p > T else 0
    if k == 3: return T // p if p > 1 and T % p == 0 else 0
    if k == 4: x = T * p; return x if p > 1 and x <= L else 0
    return p // T if p > T and p % T == 0 else 0

def step_for(T, x, p, k):
    if k == 0: return ('+', x, p)
    if k == 1: return ('-', x, p)
    if k == 2: return ('-', p, x)
    if k == 3: return ('*', x, p)
    if k == 4: return ('/', x, p)
    return ('/', p, x)

def apply_host(op, a, b, L):
    if op == '+': v = a + b
    elif op == '-': v = a - b
    elif op == '*': v = a * b
    else:
        if b == 0 or a % b: return 0
        v = a // b
    return v if 1 <= v <= L else 0


class SplitSearch:
    """Wraps GPUMITM2 tables + multi-witness kernels."""
    def __init__(self, mitm):
        import cupy as cp
        self.cp = cp; self.m = mitm
        self.mod = cp.RawModule(code=CUDA_SRC, options=('-std=c++14',))
        self.k = {n: self.mod.get_function(n) for n in ['pool_into_multi', 'list_into_multi']}
        self.W = 8

    def _go(self, name, n, args, block=256):
        n = int(n)
        if n <= 0: return
        self.k[name](((n + block - 1) // block,), (block,), args)

    def _slots(self, vals, keys, mask):
        cp = self.cp
        q = cp.asarray(np.array(vals, dtype=np.uint64)); out = cp.zeros(len(vals), dtype=cp.int64)
        self.m._go('lookup', len(vals), (q, np.int32(len(vals)), keys, mask, out))
        return out.get()

    def where(self, v):
        if self._slots([v], self.m.pk, self.m.pmask)[0] >= 0: return 0
        if self._slots([v], self.m.r1k, self.m.r1mask)[0] >= 0: return 1
        if self._slots([v], self.m.r2k, self.m.r2mask)[0] >= 0: return 2
        return -1

    def chain_of(self, v, steps):
        w = self.where(v)
        if w == 0: return v
        if w == 1:
            s = self._slots([v], self.m.r1k, self.m.r1mask)[0]; pay = int(self.m.r1pay[int(s)].get())
            i, j, op = pay & 0xFFFF, (pay >> 16) & 0xFFFF, (pay >> 32) & 7
            steps.append((v, OPS[op], self.m.pool_h[i], self.m.pool_h[j])); return v
        if w == 2:
            s = self._slots([v], self.m.r2k, self.m.r2mask)[0]; pay = int(self.m.r2pay[int(s)].get())
            xi, pj, code = pay & 0xFFFFFF, (pay >> 24) & 0xFFFF, (pay >> 40) & 7
            x = int(self.m.r1list[xi].get()); self.chain_of(x, steps)
            p = x if pj == 65535 else self.m.pool_h[pj]
            op, a, b = [('+', x, p), ('*', x, p), ('-', x, p), ('-', p, x), ('/', x, p), ('/', p, x)][code]
            steps.append((v, op, a, b)); return v
        raise RuntimeError('value not in tables')

    def _multi(self, qv, mode):
        """mode: ('pool', keys) -> grid nq*m*6 ; ('list', lst) -> grid nq*nl*6"""
        cp = self.cp; nq = int(qv.size); W = self.W
        cnt = cp.zeros(nq, dtype=cp.uint32)
        wit = cp.zeros(nq * W * 2, dtype=cp.int64)
        if mode[0] == 'pool':
            keys, mask = mode[1]
            self._go('pool_into_multi', nq * self.m.m * 6,
                     (qv, np.int32(nq), self.m.pool, np.int32(self.m.m), self.m.Lu,
                      keys, mask, self.m.pk, self.m.pmask, cnt, wit, np.int32(W)))
            nl = self.m.m
        else:
            lst, keys, mask = mode[1]
            nl = int(lst.size)
            self._go('list_into_multi', nq * nl * 6,
                     (qv, np.int32(nq), lst, np.int64(nl), self.m.Lu,
                      keys, mask, self.m.pk, self.m.pmask, cnt, wit, np.int32(W)))
        c = cnt.get(); wh = wit.get()
        out = []
        for q in range(nq):
            ws = []
            for w in range(min(int(c[q]), W)):
                p_idx = int(wh[q * W * 2 + 2 * w]); code = int(wh[q * W * 2 + 2 * w + 1])
                ws.append((p_idx, code))
            out.append(ws)
        return out

    def witnesses(self, T):
        """all shapes up to 5 fresh values for target T; returns list of (nnew, steps)"""
        L = self.m.L; res = []
        cp = self.cp
        q = cp.asarray(np.array([T], dtype=np.uint64))
        # 3a: X = A o pool[j], A in R2  (<=3 new)
        for (p_idx, k) in self._multi(q, ('pool', (self.m.r2k, self.m.r2mask)))[0]:
            p = self.m.pool_h[p_idx]; A = inv_host(T, p, L, k)
            steps = []; self.chain_of(A, steps); steps.append((T,) + step_for(T, A, p, k))
            res.append(steps)
        # 3b: X = A o x, A in R1, x in R1 (<=3 new)
        for (t_idx, k) in self._multi(q, ('list', (self.m.r1list, self.m.r1k, self.m.r1mask)))[0]:
            x = int(self.m.r1list[t_idx].get()); A = inv_host(T, x, L, k)
            steps = []; self.chain_of(A, steps); self.chain_of(x, steps); steps.append((T,) + step_for(T, A, x, k))
            res.append(steps)
        # 4b: X = A o x, A in R2, x in R1 (<=4 new)
        for (t_idx, k) in self._multi(q, ('list', (self.m.r1list, self.m.r2k, self.m.r2mask)))[0]:
            x = int(self.m.r1list[t_idx].get()); A = inv_host(T, x, L, k)
            steps = []; self.chain_of(A, steps); self.chain_of(x, steps); steps.append((T,) + step_for(T, A, x, k))
            res.append(steps)
        # 5c: X = A o y, A,y in R2 (<=5 new)
        if self.m.nr2 <= 60_000_000:
            for (t_idx, k) in self._multi(q, ('list', (self.m.r2list, self.m.r2k, self.m.r2mask)))[0]:
                y = int(self.m.r2list[t_idx].get()); A = inv_host(T, y, L, k)
                steps = []; self.chain_of(A, steps); self.chain_of(y, steps); steps.append((T,) + step_for(T, A, y, k))
                res.append(steps)
        return res
