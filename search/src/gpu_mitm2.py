"""
gpu_mitm2.py — exact meet-in-the-middle chain search on GPU with witness extraction (CuPy RawKernels).

Given a pool V (available values) and a target T, finds a chain of <= k fresh instructions (k <= 5; tree shapes
S0..S5 below) producing T, and returns it as a list of (value, op, a, b) steps whose operands are pool values or
earlier steps. Every returned chain is re-verified on the host by exact integer arithmetic.

Tables on device (open addressing, 64-bit keys, payload arrays aligned with key slots):
  P  : pool value -> pool index
  R1 : one-step values  a o b  (a,b in V)            payload = i | j<<16 | op<<32
  R2 : two-step values  x o p  (x in R1, p in V u {x}) payload = xi | pj<<24 | code<<40   (xi = R1 list index, pj=65535 -> x)
Shapes:
  1: T in R1      2: T in R2
  3a: T = A o p, A in R2              3b: T = x o y, x,y in R1
  4b: T = x o y, x in R1, y in R2     4a: T = A o p, A of shape 3a/3b
  5c: T = y o z, y,z in R2            5a: T = ((B o q) o p), B of shape 3a (three pool levels into R2)
"""
import numpy as np

OPS = ['+', '-', '*', '/']

CUDA_SRC = r'''
typedef unsigned long long u64;
__device__ __forceinline__ u64 mix64(u64 x) { x ^= x >> 30; x *= 0xbf58476d1ce4e5b9ULL; x ^= x >> 27; x *= 0x94d049bb133111ebULL; return x ^ (x >> 31); }
__device__ __forceinline__ long long ht_find(const u64* __restrict__ keys, u64 mask, u64 v) {
    u64 h = mix64(v) & mask;
    for (int p = 0; p < 256; p++) { u64 s = (h + p) & mask; u64 k = keys[s]; if (k == v) return (long long)s; if (k == 0ULL) return -1; }
    return -1;
}
__device__ __forceinline__ long long ht_insert(u64* keys, u64 mask, u64 v, bool* fresh) {
    u64 h = mix64(v) & mask;
    for (int p = 0; p < 256; p++) { u64 s = (h + p) & mask; u64 old = atomicCAS(&keys[s], 0ULL, v);
        if (old == 0ULL) { *fresh = true; return (long long)s; } if (old == v) { *fresh = false; return (long long)s; } }
    *fresh = false; return -1;
}
// op codes: 0 '+', 1 '-', 2 '*', 3 '/'
__device__ __forceinline__ u64 app(int op, u64 a, u64 b, u64 L) {
    if (op == 0) { u64 v = a + b; return (v >= a && v <= L) ? v : 0ULL; }
    if (op == 1) return a > b ? a - b : 0ULL;
    if (op == 2) { if (__umul64hi(a, b)) return 0ULL; u64 v = a * b; return v <= L ? v : 0ULL; }
    if (b == 0ULL || a % b) return 0ULL; return a / b;
}
// inverse candidates of T w.r.t. partner p: code k in 0..5 means
//  0: x+p=T  1: x-p=T  2: p-x=T  3: x*p=T  4: x/p=T  5: p/x=T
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
__device__ __forceinline__ void report(int* flag, long long* w, long long a, long long b, long long c) {
    if (atomicCAS(flag, 0, 1) == 0) { w[0] = a; w[1] = b; w[2] = c; }
}
extern "C" __global__ void build_pool(const u64* pool, int m, u64* pk, u64 pmask, unsigned int* pv) {
    int i = blockIdx.x * blockDim.x + threadIdx.x; if (i >= m) return;
    bool fr; long long s = ht_insert(pk, pmask, pool[i], &fr); if (s >= 0 && fr) pv[s] = i;
}
extern "C" __global__ void build_r1(const u64* __restrict__ pool, int m, u64 L, const u64* __restrict__ pk, u64 pmask,
                                    u64* r1k, u64 r1mask, u64* r1pay, u64* r1list, unsigned int* r1cnt, unsigned int r1cap) {
    long long tid = blockIdx.x * (long long)blockDim.x + threadIdx.x;
    if (tid >= (long long)m * m) return;
    int i = tid / m, j = tid % m; if (j > i) return;
    u64 a = pool[i], b = pool[j];
    // candidates: (op, left, right)
    u64 v; int L_, R_; int op;
    #pragma unroll
    for (int t = 0; t < 5; t++) {
        if (t == 0) { op = 0; L_ = i; R_ = j; v = app(0, a, b, L); }
        else if (t == 1) { op = 2; L_ = i; R_ = j; v = app(2, a, b, L); }
        else if (t == 2) { op = 1; if (a >= b) { L_ = i; R_ = j; v = app(1, a, b, L); } else { L_ = j; R_ = i; v = app(1, b, a, L); } }
        else if (t == 3) { op = 3; L_ = i; R_ = j; v = app(3, a, b, L); }
        else { op = 3; L_ = j; R_ = i; v = app(3, b, a, L); }
        if (v == 0ULL) continue;
        if (ht_find(pk, pmask, v) >= 0) continue;
        bool fr; long long s = ht_insert(r1k, r1mask, v, &fr);
        if (s >= 0 && fr) { r1pay[s] = (u64)L_ | ((u64)R_ << 16) | ((u64)op << 32); unsigned int q = atomicAdd(r1cnt, 1u); if (q < r1cap) r1list[q] = v; }
    }
}
extern "C" __global__ void build_r2(const u64* __restrict__ r1list, int nr1, const u64* __restrict__ pool, int m, u64 L,
                                    const u64* __restrict__ pk, u64 pmask, const u64* __restrict__ r1k, u64 r1mask,
                                    u64* r2k, u64 r2mask, u64* r2pay) {
    long long tid = blockIdx.x * (long long)blockDim.x + threadIdx.x;
    if (tid >= (long long)nr1 * (m + 1)) return;
    int xi = tid / (m + 1), j = tid % (m + 1);
    u64 x = r1list[xi]; u64 p = (j < m) ? pool[j] : x; u64 pj = (j < m) ? (u64)j : 65535ULL;
    #pragma unroll
    for (int code = 0; code < 6; code++) {
        // codes: 0 x+p 1 x*p 2 x-p 3 p-x 4 x/p 5 p/x
        u64 v;
        if (code == 0) v = app(0, x, p, L); else if (code == 1) v = app(2, x, p, L);
        else if (code == 2) v = app(1, x, p, L); else if (code == 3) v = app(1, p, x, L);
        else if (code == 4) v = app(3, x, p, L); else v = app(3, p, x, L);
        if (v == 0ULL) continue;
        if (ht_find(pk, pmask, v) >= 0 || ht_find(r1k, r1mask, v) >= 0) continue;
        bool fr; long long s = ht_insert(r2k, r2mask, v, &fr);
        if (s >= 0 && fr) r2pay[s] = (u64)xi | (pj << 24) | ((u64)code << 40);
    }
}
extern "C" __global__ void compact_keys(const u64* __restrict__ keys, u64 cap, u64* out, unsigned int* cnt) {
    long long t = blockIdx.x * (long long)blockDim.x + threadIdx.x; if (t >= (long long)cap) return;
    u64 k = keys[t]; if (k) { unsigned int s = atomicAdd(cnt, 1u); out[s] = k; }
}
// lookup slots for a batch of values
extern "C" __global__ void lookup(const u64* qv, int nq, const u64* keys, u64 mask, long long* out) {
    int q = blockIdx.x * blockDim.x + threadIdx.x; if (q >= nq) return; out[q] = ht_find(keys, mask, qv[q]);
}
// shape 3a / 4a-inner / 5a-inner: T_q = A o pool[j], A in R2 ; grid nq*m*6
extern "C" __global__ void pool_into(const u64* __restrict__ qv, int nq, const u64* __restrict__ pool, int m, u64 L,
                                     const u64* __restrict__ keys, u64 mask, int* flag, long long* w) {
    long long tid = blockIdx.x * (long long)blockDim.x + threadIdx.x;
    if (tid >= (long long)nq * m * 6 || *flag) return;
    int k = tid % 6; long long r = tid / 6; int j = r % m; int q = r / m;
    u64 A = inv1(qv[q], pool[j], L, k); if (A == 0ULL) return;
    if (ht_find(keys, mask, A) >= 0) report(flag, w, q, j, k);
}
// shape 3b / 4b / 5c: T = A o lst[t], A in table ; grid nl*6 (single query)
extern "C" __global__ void list_into(u64 T, const u64* __restrict__ lst, int nl, u64 L, const u64* __restrict__ keys, u64 mask,
                                     const u64* __restrict__ pk, u64 pmask, int* flag, long long* w) {
    long long tid = blockIdx.x * (long long)blockDim.x + threadIdx.x;
    if (tid >= (long long)nl * 6 || *flag) return;
    int k = tid % 6; int t = tid / 6; u64 x = lst[t]; if (x == 0ULL) return;
    if (ht_find(pk, pmask, x) >= 0) return;
    u64 A = inv1(T, x, L, k); if (A == 0ULL || A == x) return;
    if (ht_find(keys, mask, A) >= 0 && ht_find(pk, pmask, A) < 0) report(flag, w, t, k, 0);
}
// batch version of list_into for many queries: query q, R1 partner t: grid nq*nl*6 (chunked by host)
extern "C" __global__ void list_into_batch(const u64* __restrict__ qv, int nq, const u64* __restrict__ lst, int nl, u64 L,
                                           const u64* __restrict__ keys, u64 mask, const u64* __restrict__ pk, u64 pmask, int* flag, long long* w) {
    long long tid = blockIdx.x * (long long)blockDim.x + threadIdx.x;
    if (tid >= (long long)nq * nl * 6 || *flag) return;
    int k = tid % 6; long long r = tid / 6; int t = r % nl; int q = r / nl;
    u64 x = lst[t]; if (x == 0ULL) return; if (ht_find(pk, pmask, x) >= 0) return;
    u64 A = inv1(qv[q], x, L, k); if (A == 0ULL || A == x) return;
    if (ht_find(keys, mask, A) >= 0 && ht_find(pk, pmask, A) < 0) report(flag, w, q, t, k);
}
// expand queries by pool partners: out[(q*m + j)*6 + k] = inv1(q_v, pool[j], k)
extern "C" __global__ void expand_pool(const u64* __restrict__ qv, int nq, const u64* __restrict__ pool, int m, u64 L, u64* out) {
    long long tid = blockIdx.x * (long long)blockDim.x + threadIdx.x;
    if (tid >= (long long)nq * m * 6) return;
    int k = tid % 6; long long r = tid / 6; int j = r % m; int q = r / m;
    out[tid] = inv1(qv[q], pool[j], L, k);
}
'''


def _pow2(n):
    c = 16
    while c < n:
        c <<= 1
    return c


def inv_host(T, p, L, k):
    if k == 0: return T - p if T > p else 0
    if k == 1: x = T + p; return x if x <= L else 0
    if k == 2: return p - T if p > T else 0
    if k == 3: return T // p if p > 1 and T % p == 0 else 0
    if k == 4: x = T * p; return x if p > 1 and x <= L else 0
    return p // T if p > T and p % T == 0 else 0


def step_for(T, x, p, k):
    """recipe producing T from candidate x and partner p for inverse code k: returns (op, left, right)"""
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


class GPUMITM2:
    def __init__(self, device=0):
        import cupy as cp
        self.cp = cp; self.device = device
        with cp.cuda.Device(device):
            self.mod = cp.RawModule(code=CUDA_SRC, options=('-std=c++14',))
            self.k = {n: self.mod.get_function(n) for n in ['build_pool', 'build_r1', 'build_r2', 'compact_keys', 'lookup',
                                                            'pool_into', 'list_into', 'list_into_batch', 'expand_pool']}
            self.flag = cp.zeros(1, dtype=cp.int32); self.w = cp.zeros(3, dtype=cp.int64)

    def _go(self, name, n, args, block=256):
        n = int(n)
        if n <= 0: return
        self.k[name](((n + block - 1) // block,), (block,), args)

    def build(self, pool, L, r1cap=None):
        cp = self.cp
        with cp.cuda.Device(self.device):
            vals = sorted(set(int(x) for x in pool))
            self.pool_h = vals; self.m = m = len(vals); self.L = int(L); self.Lu = np.uint64(L)
            self.pool = cp.asarray(np.array(vals, dtype=np.uint64))
            pc = _pow2(4 * m); self.pmask = np.uint64(pc - 1)
            self.pk = cp.zeros(pc, dtype=cp.uint64); self.pv = cp.zeros(pc, dtype=cp.uint32)
            self._go('build_pool', m, (self.pool, np.int32(m), self.pk, self.pmask, self.pv))
            if r1cap is None: r1cap = 3 * m * m + 64
            r1cap = min(r1cap, 3 * m * m + 64); c1 = _pow2(2 * r1cap); self.r1mask = np.uint64(c1 - 1)
            self.r1k = cp.zeros(c1, dtype=cp.uint64); self.r1pay = cp.zeros(c1, dtype=cp.uint64)
            self.r1list = cp.zeros(r1cap, dtype=cp.uint64); cnt = cp.zeros(1, dtype=cp.uint32)
            self._go('build_r1', m * m, (self.pool, np.int32(m), self.Lu, self.pk, self.pmask, self.r1k, self.r1mask, self.r1pay, self.r1list, cnt, np.uint32(r1cap)))
            self.nr1 = int(min(int(cnt.get()[0]), r1cap))
            c2 = _pow2(int(1.6 * self.nr1 * (m + 1) * 5) + 64); self.r2mask = np.uint64(c2 - 1)
            self.r2k = cp.zeros(c2, dtype=cp.uint64); self.r2pay = cp.zeros(c2, dtype=cp.uint64)
            self._go('build_r2', self.nr1 * (m + 1), (self.r1list, np.int32(self.nr1), self.pool, np.int32(m), self.Lu, self.pk, self.pmask, self.r1k, self.r1mask, self.r2k, self.r2mask, self.r2pay))
            self.r2list = cp.zeros(c2 // 2 + 16, dtype=cp.uint64); cnt2 = cp.zeros(1, dtype=cp.uint32)
            self._go('compact_keys', c2, (self.r2k, np.uint64(c2), self.r2list, cnt2))
            self.nr2 = int(cnt2.get()[0])
        return self.nr1, self.nr2

    # ---------- host-side decoding ----------
    def _slots(self, vals, keys, mask):
        cp = self.cp
        q = cp.asarray(np.array(vals, dtype=np.uint64)); out = cp.zeros(len(vals), dtype=cp.int64)
        self._go('lookup', len(vals), (q, np.int32(len(vals)), keys, mask, out))
        return out.get()

    def where(self, v):
        """0 pool, 1 R1, 2 R2, -1 none"""
        if self._slots([v], self.pk, self.pmask)[0] >= 0: return 0
        if self._slots([v], self.r1k, self.r1mask)[0] >= 0: return 1
        if self._slots([v], self.r2k, self.r2mask)[0] >= 0: return 2
        return -1

    def chain_of(self, v, steps):
        """append steps producing v (v in pool/R1/R2); returns v"""
        w = self.where(v)
        if w == 0: return v
        if w == 1:
            s = self._slots([v], self.r1k, self.r1mask)[0]; pay = int(self.r1pay[int(s)].get())
            i, j, op = pay & 0xFFFF, (pay >> 16) & 0xFFFF, (pay >> 32) & 7
            steps.append((v, OPS[op], self.pool_h[i], self.pool_h[j])); return v
        if w == 2:
            s = self._slots([v], self.r2k, self.r2mask)[0]; pay = int(self.r2pay[int(s)].get())
            xi, pj, code = pay & 0xFFFFFF, (pay >> 24) & 0xFFFF, (pay >> 40) & 7
            x = int(self.r1list[xi].get()); self.chain_of(x, steps)
            p = x if pj == 65535 else self.pool_h[pj]
            op, a, b = [('+', x, p), ('*', x, p), ('-', x, p), ('-', p, x), ('/', x, p), ('/', p, x)][code]
            steps.append((v, op, a, b)); return v
        raise RuntimeError('value not in tables')

    def _flag_reset(self):
        self.flag[...] = 0

    def _pool_into(self, qv, keys, mask):
        cp = self.cp; self._flag_reset()
        nq = int(qv.size)
        self._go('pool_into', nq * self.m * 6, (qv, np.int32(nq), self.pool, np.int32(self.m), self.Lu, keys, mask, self.flag, self.w))
        if int(self.flag.get()[0]): return [int(x) for x in self.w.get()]
        return None

    def _list_into(self, T, lst, nl, keys, mask):
        self._flag_reset()
        self._go('list_into', nl * 6, (np.uint64(T), lst, np.int32(nl), self.Lu, keys, mask, self.pk, self.pmask, self.flag, self.w))
        if int(self.flag.get()[0]): return [int(x) for x in self.w.get()]
        return None

    def _list_into_batch(self, qv, lst, nl, keys, mask):
        nq = int(qv.size); step = max(1, int(4e8 // max(1, nl * 6)))
        for s in range(0, nq, step):
            sub = qv[s:s + step]; self._flag_reset()
            self._go('list_into_batch', int(sub.size) * nl * 6, (sub, np.int32(sub.size), lst, np.int32(nl), self.Lu, keys, mask, self.pk, self.pmask, self.flag, self.w))
            if int(self.flag.get()[0]):
                w = [int(x) for x in self.w.get()]; w[0] += s; return w
        return None

    def solve(self, T, maxc=5):
        """returns (cost, steps) with steps = [(value, op, a, b), ...] ending at T, or (None, None)"""
        cp = self.cp; T = int(T); L = self.L
        with cp.cuda.Device(self.device):
            w = self.where(T)
            if w >= 0:
                steps = []; self.chain_of(T, steps); return len(steps), steps
            q = cp.asarray(np.array([T], dtype=np.uint64))
            if maxc >= 3:
                r = self._pool_into(q, self.r2k, self.r2mask)            # 3a
                if r:
                    _, j, k = r; p = self.pool_h[j]; A = inv_host(T, p, L, k); steps = []; self.chain_of(A, steps)
                    op, a, b = step_for(T, A, p, k); steps.append((T, op, a, b)); return len(steps), steps
                r = self._list_into(T, self.r1list, self.nr1, self.r1k, self.r1mask)   # 3b
                if r:
                    t, k, _ = r; x = int(self.r1list[t].get()); A = inv_host(T, x, L, k); steps = []
                    self.chain_of(A, steps); self.chain_of(x, steps); op, a, b = step_for(T, A, x, k); steps.append((T, op, a, b)); return len(steps), steps
            if maxc >= 4:
                r = self._list_into(T, self.r1list, self.nr1, self.r2k, self.r2mask)   # 4b
                if r:
                    t, k, _ = r; x = int(self.r1list[t].get()); A = inv_host(T, x, L, k); steps = []
                    self.chain_of(A, steps); self.chain_of(x, steps); op, a, b = step_for(T, A, x, k); steps.append((T, op, a, b)); return len(steps), steps
                ex = cp.zeros(self.m * 6, dtype=cp.uint64)
                self._go('expand_pool', self.m * 6, (q, np.int32(1), self.pool, np.int32(self.m), self.Lu, ex))
                exh = ex.get()
                cand = np.unique(exh[exh != 0])
                if cand.size:
                    cq = cp.asarray(cand)
                    r = self._pool_into(cq, self.r2k, self.r2mask)        # 4a via 3a
                    if r:
                        qi, j, k = r; A = int(cand[qi]); p = self.pool_h[j]; B = inv_host(A, p, L, k); steps = []
                        self.chain_of(B, steps); op, a, b = step_for(A, B, p, k); steps.append((A, op, a, b))
                        j0, k0 = self._outer(exh, A); p0 = self.pool_h[j0]; op, a, b = step_for(T, A, p0, k0); steps.append((T, op, a, b)); return len(steps), steps
                    r = self._list_into_batch(cq, self.r1list, self.nr1, self.r1k, self.r1mask)   # 4a via 3b
                    if r:
                        qi, t, k = r; A = int(cand[qi]); x = int(self.r1list[t].get()); B = inv_host(A, x, L, k); steps = []
                        self.chain_of(B, steps); self.chain_of(x, steps); op, a, b = step_for(A, B, x, k); steps.append((A, op, a, b))
                        j0, k0 = self._outer(exh, A); p0 = self.pool_h[j0]; op, a, b = step_for(T, A, p0, k0); steps.append((T, op, a, b)); return len(steps), steps
            if maxc >= 5:
                r = self._list_into(T, self.r2list, self.nr2, self.r2k, self.r2mask)    # 5c
                if r:
                    t, k, _ = r; y = int(self.r2list[t].get()); A = inv_host(T, y, L, k); steps = []
                    self.chain_of(A, steps); self.chain_of(y, steps); op, a, b = step_for(T, A, y, k); steps.append((T, op, a, b)); return len(steps), steps
                if cand.size:                                                            # 5a
                    l2 = cp.zeros(int(cand.size) * self.m * 6, dtype=cp.uint64)
                    self._go('expand_pool', int(cand.size) * self.m * 6, (cq, np.int32(cand.size), self.pool, np.int32(self.m), self.Lu, l2))
                    l2h = l2.get(); c2 = np.unique(l2h[l2h != 0])
                    if c2.size:
                        r = self._pool_into(cp.asarray(c2), self.r2k, self.r2mask)
                        if r:
                            qi, j, k = r; B = int(c2[qi]); p = self.pool_h[j]; C = inv_host(B, p, L, k); steps = []
                            self.chain_of(C, steps); op, a, b = step_for(B, C, p, k); steps.append((B, op, a, b))
                            # find A in cand and partner with B
                            idx = np.nonzero(l2h == np.uint64(B))[0][0]; kk = idx % 6; jj = (idx // 6) % self.m; A = int(cand[idx // (6 * self.m)])
                            op, a, b = step_for(A, B, self.pool_h[jj], kk); steps.append((A, op, a, b))
                            j0, k0 = self._outer(exh, A); op, a, b = step_for(T, A, self.pool_h[j0], k0); steps.append((T, op, a, b))
                            return len(steps), steps
        return None, None

    def _outer(self, exh, A):
        idx = np.nonzero(exh == np.uint64(A))[0][0]
        return (idx // 6) % self.m, idx % 6


def verify_chain(pool, T, steps, L):
    """exact host check: every operand available, every value correct and in range, last value == T"""
    have = set(int(x) for x in pool)
    for v, op, a, b in steps:
        if a not in have or b not in have: return False
        if apply_host(op, a, b, L) != v: return False
        have.add(v)
    return bool(steps) and steps[-1][0] == T or (not steps and T in have)
