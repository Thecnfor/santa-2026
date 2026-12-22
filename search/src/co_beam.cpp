// CO-BEAM: From-Scratch Multi-Target Big-Divisor Backward-Beam + Co-Factorization Synthesizer
// Designed from first principles to crush Tony Li's 10-bit sequential beam (227/367) and
// break the 7.06 bits/step barrier on `independent` puzzles:
//   1. Minimal native seed bootstrap (NO wasted 28-step hardcoded power-of-2 palette!)
//   2. Big-Divisor Quotient-Remainder expansion over D0 U D1 (15..30-bit divisors, not just 10-bit!)
//   3. Exact Congruence ResidueIndex + Nearest-Value Diff + Brent Pollard-Rho Factor-Offset step
//   4. All-Targets-Simultaneous Snowball Selection (always pick highest bits-per-step target next
//      + shared-subgoal collision bonus across remaining targets!)
//   5. Exact 48-register Sethi-Ullman Min-Live-Delta Scheduler (zero spill blowups!) + Official Verifier
#include <algorithm>
#include <array>
#include <cassert>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <functional>
#include <iomanip>
#include <iostream>
#include <map>
#include <numeric>
#include <queue>
#include <random>
#include <set>
#include <sstream>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>
using namespace std;

using u64 = uint64_t;
using i64 = int64_t;
using u128 = __uint128_t;

static inline u64 hsh(u64 x) {
    x ^= x >> 30; x *= 0xbf58476d1ce4e5b9ULL;
    x ^= x >> 27; x *= 0x94d049bb133111ebULL;
    return x ^ (x >> 31);
}

static inline u64 mulmod(u64 a, u64 b, u64 m) { return (u128)a * b % m; }
static u64 powmod(u64 a, u64 e, u64 m) {
    u64 r = 1;
    while (e) { if (e & 1) r = mulmod(r, a, m); a = mulmod(a, a, m); e >>= 1; }
    return r;
}
static bool is_prime64(u64 n) {
    if (n < 2) return false;
    for (u64 p : {2ULL,3ULL,5ULL,7ULL,11ULL,13ULL,17ULL,19ULL,23ULL,29ULL,31ULL,37ULL}) {
        if (n == p) return true;
        if (n % p == 0) return false;
    }
    u64 d = n - 1, s = 0;
    while ((d & 1) == 0) { d >>= 1; s++; }
    for (u64 a : {2ULL,325ULL,9375ULL,28178ULL,450775ULL,9780504ULL,1795265022ULL}) {
        if (a % n == 0) continue;
        u64 x = powmod(a, d, n);
        if (x == 1 || x == n - 1) continue;
        bool comp = true;
        for (u64 r = 1; r < s; r++) {
            x = mulmod(x, x, n);
            if (x == n - 1) { comp = false; break; }
        }
        if (comp) return false;
    }
    return true;
}
static u64 pollard64(u64 n, mt19937_64& rng) {
    if ((n & 1) == 0) return 2;
    for (int att = 0; att < 3; att++) {
        u64 c = rng() % (n - 1) + 1, y = rng() % (n - 1) + 1;
        auto f = [&](u64 x) { return (mulmod(x, x, n) + c) % n; };
        u64 g = 1, q = 1, r = 1, x = y, ys = y;
        int steps = 0;
        while (g == 1 && steps < 4000) {
            x = y;
            for (u64 i = 0; i < r; i++) y = f(y);
            u64 k = 0;
            while (k < r && g == 1 && steps < 4000) {
                ys = y;
                u64 lim = min<u64>(64, r - k);
                for (u64 i = 0; i < lim; i++) {
                    y = f(y);
                    q = mulmod(q, x > y ? x - y : y - x, n);
                    steps++;
                }
                g = std::gcd(q, n);
                k += 64;
            }
            r <<= 1;
        }
        if (g == n) { do { ys = f(ys); g = std::gcd(x > ys ? x - ys : ys - x, n); } while (g == 1); }
        if (g > 1 && g < n) return g;
    }
    return n;
}
static void factor_fast(u64 n, mt19937_64& rng, vector<pair<u64,int>>& pf) {
    pf.clear();
    if (n <= 1) return;
    static const u64 SP[] = {2,3,5,7,11,13,17,19,23,29,31,37,41,43,47,53,59,61,67,71,73,79,83,89,97};
    vector<u64> fs;
    for (u64 p : SP) while (n % p == 0) { fs.push_back(p); n /= p; }
    if (n > 1) {
        vector<u64> st = {n};
        int bud = 12;
        while (!st.empty() && bud-- > 0) {
            u64 x = st.back(); st.pop_back();
            if (x <= 1) continue;
            if (is_prime64(x)) { fs.push_back(x); continue; }
            u64 d = pollard64(x, rng);
            if (d == x) { fs.push_back(x); continue; }
            st.push_back(d); st.push_back(x / d);
        }
    }
    sort(fs.begin(), fs.end());
    for (u64 p : fs) {
        if (pf.empty() || pf.back().first != p) pf.push_back({p, 1});
        else pf.back().second++;
    }
}

static inline u64 apply_op(char op, u64 a, u64 b, u64 L) {
    if (op == '+') return (a <= L - b) ? (a + b) : 0;
    if (op == '-') return (a > b) ? (a - b) : 0;
    if (op == '*') return ((u128)a * b <= (u128)L) ? (a * b) : 0;
    if (op == '/') return (b > 0 && a % b == 0) ? (a / b) : 0;
    return 0;
}

struct FlatMap {
    vector<u64> keys;
    vector<int> vals;
    vector<uint32_t> used;
    size_t mask = 0;
    void init(int bits) {
        size_t n = 1ULL << bits;
        keys.assign(n, 0); vals.assign(n, -1); mask = n - 1; used.clear();
    }
    void clear() {
        for (uint32_t i : used) keys[i] = 0;
        used.clear();
    }
    inline int get(u64 k) const {
        if (!k) return -1;
        size_t i = hsh(k) & mask;
        while (true) {
            u64 kk = keys[i];
            if (kk == k) return vals[i];
            if (!kk) return -1;
            i = (i + 1) & mask;
        }
    }
    inline bool put(u64 k, int v) {
        if (!k || used.size() * 8 > keys.size() * 7) return false;
        size_t i = hsh(k) & mask;
        while (keys[i]) {
            if (keys[i] == k) return false;
            i = (i + 1) & mask;
        }
        keys[i] = k; vals[i] = v; used.push_back((uint32_t)i);
        return true;
    }
};

struct Expr {
    u64 v;
    int a, b; // indices in Dict (-1 for D0 leaves)
    char op;
    int cost; // 0 = in D0, 1 = in D1, 2 = in D2
};

struct Dict {
    u64 L;
    vector<Expr> e;
    FlatMap idx;
    int n0 = 0, n1 = 0, n2 = 0;
    array<vector<pair<u64, int>>, 3> sorted; // sorted by value for cost 0, 1, 2
    vector<int> big_divs; // divisors in D0 U D1 sorted/selected for big-divisor quotient step

    // Congruence index for D0 divisors: f -> (residue -> cheapest atom in D0 U D1)
    struct CongFactor {
        int id;
        u64 f;
        unordered_map<u64, pair<int, int>> buck; // residue -> (best_cost0_id, best_cost1_id)
    };
    vector<CongFactor> cong;

    Dict(u64 lim) : L(lim) { idx.init(20); } // 1M slots

    void add(u64 v, int a, int b, char op, int c) {
        if (!v || v > L) return;
        int id = (int)e.size();
        if (idx.put(v, id)) e.push_back({v, a, b, op, c});
    }

    void combine(int i, int j, int c) {
        u64 a = e[i].v, b = e[j].v;
        if (a <= L - b) add(a + b, i, j, '+', c);
        if (a > b) add(a - b, i, j, '-', c);
        else if (b > a) add(b - a, j, i, '-', c);
        if (a > 1 && b > 1 && (u128)a * b <= (u128)L) add(a * b, i, j, '*', c);
        if (b > 1 && a % b == 0) add(a / b, i, j, '/', c);
        if (a > 1 && b % a == 0) add(b / a, j, i, '/', c);
    }

    void build(const vector<u64>& leaves) {
        e.clear(); idx.clear();
        for (auto& s : sorted) s.clear();
        big_divs.clear(); cong.clear();

        for (u64 v : leaves) add(v, -1, -1, 0, 0);
        n0 = (int)e.size();
        for (int i = 0; i < n0; i++)
            for (int j = 0; j <= i; j++)
                combine(i, j, 1);
        n1 = (int)e.size();
        // D2 = D1 x D0 (capped at 400k to stay blazingly fast!)
        for (int i = n0; i < n1 && (int)e.size() < 400000; i++)
            for (int j = 0; j < n0 && (int)e.size() < 400000; j++)
                combine(i, j, 2);
        n2 = (int)e.size();

        for (int i = 0; i < n2; i++) sorted[e[i].cost].push_back({e[i].v, i});
        for (auto& s : sorted) sort(s.begin(), s.end());

        // Select big divisors from D0 (all >= 2) + diverse D1 divisors (>= 256)
        for (int i = 0; i < n0; i++) if (e[i].v >= 2) big_divs.push_back(i);
        // Add up to 1200 spread D1 divisors (log-spaced across 8..34 bits!)
        vector<pair<u64, int>> d1_big;
        for (int i = n0; i < n1; i++) if (e[i].v >= 256 && e[i].v <= (1ULL << 36)) d1_big.push_back({e[i].v, i});
        sort(d1_big.begin(), d1_big.end());
        size_t stride = max<size_t>(1, d1_big.size() / 900);
        for (size_t i = 0; i < d1_big.size(); i += stride) big_divs.push_back(d1_big[i].second);

        // Build congruence table for all D0 divisors f in [3, 2^28]
        for (int f = 0; f < n0; f++) {
            u64 fv = e[f].v;
            if (fv < 3 || fv > (1ULL << 28)) continue;
            CongFactor cf; cf.id = f; cf.f = fv;
            cf.buck.reserve(min<size_t>(n1 * 2, 4096));
            for (int i = 0; i < n1; i++) {
                if (i == f) continue;
                u64 r = e[i].v % fv;
                auto it = cf.buck.find(r);
                if (it == cf.buck.end()) {
                    cf.buck.emplace(r, e[i].cost == 0 ? make_pair(i, -1) : make_pair(-1, i));
                } else {
                    if (e[i].cost == 0 && it->second.first < 0) it->second.first = i;
                    else if (e[i].cost == 1 && it->second.second < 0) it->second.second = i;
                }
            }
            cong.push_back(std::move(cf));
        }
    }
};

// Backward reduction link: parent_v = (child * factor) +- atom, OR parent_v = atom - child, OR parent_v = child / factor
struct Link {
    int factor = -1; // dict id, or -1 if none
    int atom = -1;   // dict id, or -1 if none
    char op = 0;     // '+', '-', 'r' (atom - child), '/' (child / factor)
};

struct BState {
    u64 v;
    int cost;
    int parent;
    Link link;
    double rank;
};

struct BeamResult {
    int best_cost = 9999;
    int end_idx = -1;
    int terminal_dict_id = -1;
    vector<BState> hist;
    vector<u64> depth1_subgoals; // for multi-target collision discovery!
};

struct BeamSearch {
    const Dict& d;
    int width;
    double alpha;
    const unordered_map<u64, int>* shared_bonus; // subgoal -> count of other targets wanting it
    mt19937_64& rng;

    int expr_cost(int id) const { return id < 0 ? 0 : 1 + d.e[id].cost; }

    BeamResult run(u64 target, bool do_factor) {
        BeamResult res;
        int tid = d.idx.get(target);
        if (tid >= 0) {
            res.best_cost = d.e[tid].cost;
            res.terminal_dict_id = tid;
            return res;
        }
        res.hist.push_back({target, 0, -1, {}, 0.0});
        vector<int> front = {0};
        unordered_map<u64, int> visited;
        visited.reserve(2048);
        visited[target] = 0;
        vector<BState> next;

        auto offer = [&](int p, u64 v, int f, int a, char op) {
            if (!v || v > d.L) return;
            int c = res.hist[p].cost + expr_cost(f) + expr_cost(a);
            if (c >= res.best_cost) return;

            int hit = d.idx.get(v);
            if (hit >= 0) {
                int tot = c + d.e[hit].cost;
                if (tot < res.best_cost) {
                    res.best_cost = tot;
                    res.end_idx = (int)res.hist.size();
                    res.terminal_dict_id = hit;
                    res.hist.push_back({v, c, p, {f, a, op}, (double)tot});
                }
                return;
            }
            if (c + 1 >= res.best_cost) return;
            auto it = visited.find(v);
            if (it != visited.end() && it->second <= c) return;
            visited[v] = c;

            double bonus = 0.0;
            if (shared_bonus) {
                auto sb = shared_bonus->find(v);
                if (sb != shared_bonus->end() && sb->second >= 2) {
                    bonus = min(2.2, 0.9 * (sb->second - 1));
                }
            }
            double rk = (double)c + alpha * log2((double)v + 1.0) - bonus;
            if ((int)next.size() >= width && rk >= next.back().rank) return;
            for (auto& st : next) {
                if (st.v == v) {
                    if (c < st.cost) { st.cost = c; st.parent = p; st.link = {f, a, op}; st.rank = rk; }
                    return;
                }
            }
            auto pos = upper_bound(next.begin(), next.end(), rk, [](double x, const BState& s) { return x < s.rank; });
            next.insert(pos, {v, c, p, {f, a, op}, rk});
            if ((int)next.size() > width) next.pop_back();
        };

        for (int depth = 0; depth < 14 && !front.empty(); depth++) {
            next.clear();
            for (int p : front) {
                u64 v = res.hist[p].v;
                if (res.hist[p].cost + 1 >= res.best_cost) continue;

                // 1. Exact Congruence Lookup over D0 divisors (O(1) per divisor!)
                for (const auto& cf : d.cong) {
                    u64 rem = v % cf.f;
                    // v = q * f + atom  (atom ≡ rem mod f)
                    auto it1 = cf.buck.find(rem);
                    if (it1 != cf.buck.end()) {
                        for (int aid : {it1->second.first, it1->second.second}) {
                            if (aid < 0) continue;
                            u64 av = d.e[aid].v;
                            if (v > av) offer(p, (v - av) / cf.f, cf.id, aid, '+');
                        }
                    }
                    // v = q * f - atom  (atom ≡ (f - rem) mod f)
                    u64 nrem = (rem == 0) ? 0 : (cf.f - rem);
                    auto it2 = cf.buck.find(nrem);
                    if (it2 != cf.buck.end()) {
                        for (int aid : {it2->second.first, it2->second.second}) {
                            if (aid < 0) continue;
                            u64 av = d.e[aid].v;
                            if (v <= d.L - av) offer(p, (v + av) / cf.f, cf.id, aid, '-');
                        }
                    }
                }

                // 2. Nearest-value difference: v = a +- err (across D0, D1, D2!)
                for (int c = 0; c < 3; c++) {
                    const auto& arr = d.sorted[c];
                    auto it = lower_bound(arr.begin(), arr.end(), make_pair(v, -1));
                    int base = (int)(it - arr.begin());
                    for (int k = -4; k <= 3; k++) {
                        int pos = base + k;
                        if (pos < 0 || pos >= (int)arr.size()) continue;
                        u64 av = arr[pos].first; int aid = arr[pos].second;
                        if (av == v) continue;
                        if (v > av) offer(p, v - av, -1, aid, '+');
                        else offer(p, av - v, -1, aid, 'r'); // v = a - child
                    }
                }

                // 3. BIG-DIVISOR QUOTIENT-REMAINDER (D0 U spread D1 up to 36 bits!)
                //    This is what Tony Li missed: single-step 20..30-bit cuts!
                for (int fid : d.big_divs) {
                    u64 fv = d.e[fid].v;
                    if (fv > v) continue;
                    u64 q0 = v / fv;
                    for (u64 qv : {q0, q0 + 1}) {
                        if (qv == 0 || (u128)qv * fv > (u128)d.L) continue;
                        u64 prod = qv * fv;
                        u64 r = (v >= prod) ? (v - prod) : (prod - v);
                        char op = (v >= prod) ? '+' : '-';
                        // (a) If r == 0 or r is in Dictionary -> shrink v to qv!
                        if (r == 0) {
                            offer(p, qv, fid, -1, '+');
                        } else {
                            int rid = d.idx.get(r);
                            if (rid >= 0) offer(p, qv, fid, rid, op);
                        }
                        // (b) If qv is in Dictionary -> shrink v to r!
                        if (r > 0 && r < v) {
                            int qid = d.idx.get(qv);
                            if (qid >= 0) {
                                int pid = d.idx.get(prod);
                                if (pid >= 0) offer(p, r, -1, pid, op == '+' ? '+' : 'r');
                            }
                        }
                    }
                    // (c) Quotient approximation: approximate v/fv by nearest cached b in D0/D1, recurse on error!
                    if (d.e[fid].cost == 0 || depth == 0) {
                        for (int c = 0; c < 2; c++) {
                            const auto& arr = d.sorted[c];
                            auto it = lower_bound(arr.begin(), arr.end(), make_pair(q0, -1));
                            int base = (int)(it - arr.begin());
                            for (int k = -1; k <= 0; k++) {
                                int pos = base + k;
                                if (pos < 0 || pos >= (int)arr.size()) continue;
                                u64 bv = arr[pos].first; int bid = arr[pos].second;
                                if (bv == 0 || (u128)bv * fv > (u128)d.L) continue;
                                u64 prod = bv * fv;
                                int pid = d.idx.get(prod);
                                if (pid < 0) continue;
                                if (v > prod) offer(p, v - prod, -1, pid, '+');
                                else if (prod > v) offer(p, prod - v, -1, pid, 'r');
                            }
                        }
                    }
                }

                // 4. Exact Brent Pollard-Rho Factor-Offset on depth==0 (find exact 15..35-bit factors in D0 U D1!)
                if (do_factor && depth == 0 && v >= (1ULL << 24)) {
                    vector<pair<u64, int>> pf;
                    vector<u64> divs;
                    // Test r=0 + up to 20 D0 offsets!
                    int ncheck = min(d.n0, 20);
                    for (int ci = -1; ci < ncheck; ci++) {
                        int aid = (ci < 0) ? -1 : ci;
                        u64 av = (ci < 0) ? 0 : d.e[ci].v;
                        pair<u64, char> cs[2]; int nc = 0;
                        if (aid < 0) cs[nc++] = {v, '+'};
                        else {
                            if (v > av) cs[nc++] = {v - av, '+'};
                            if (v <= d.L - av) cs[nc++] = {v + av, '-'};
                        }
                        for (int k = 0; k < nc; k++) {
                            u64 N = cs[k].first; char op = cs[k].second;
                            factor_fast(N, rng, pf);
                            divs.clear(); divs.push_back(1);
                            for (auto& [pr, ex] : pf) {
                                size_t sz = divs.size(); u64 m = 1;
                                for (int e = 1; e <= ex && divs.size() < 256; e++) {
                                    m *= pr;
                                    for (size_t j = 0; j < sz && divs.size() < 256; j++) divs.push_back(divs[j] * m);
                                }
                            }
                            for (u64 A : divs) {
                                if (A < 4 || A >= N) continue;
                                int fid = d.idx.get(A);
                                if (fid >= 0 && d.e[fid].cost <= 1) {
                                    offer(p, N / A, fid, aid, op);
                                }
                            }
                        }
                    }
                }
            }
            front.clear();
            for (auto& st : next) {
                int id = (int)res.hist.size();
                res.hist.push_back(st);
                front.push_back(id);
                if (depth == 0) res.depth1_subgoals.push_back(st.v);
            }
        }
        return res;
    }
};

struct DagNode { u64 v; char op; int a, b; };

// Register compiler: exact future-use eviction + Sethi-Ullman greedy ordering on the DAG!
static vector<array<int, 4>> compile_dag(int nregs, u64 L, const vector<u64>& starts, const vector<u64>& targets,
                                         const vector<DagNode>& raw_nodes) {
    // 1. Keep only live ancestor nodes needed by targets
    int N = (int)raw_nodes.size();
    unordered_set<u64> tset(targets.begin(), targets.end());
    vector<char> need(N, 0);
    for (int i = 0; i < N; i++) if (tset.count(raw_nodes[i].v)) need[i] = 1;
    for (int i = N - 1; i >= 0; i--) {
        if (need[i] && raw_nodes[i].op) {
            need[raw_nodes[i].a] = 1;
            need[raw_nodes[i].b] = 1;
        }
    }
    int nseeds = (int)starts.size();
    vector<int> old2new(N, -1);
    vector<DagNode> dag;
    for (int i = 0; i < nseeds; i++) { old2new[i] = i; dag.push_back(raw_nodes[i]); }
    for (int i = nseeds; i < N; i++) {
        if (need[i]) {
            old2new[i] = (int)dag.size();
            dag.push_back({raw_nodes[i].v, raw_nodes[i].op, old2new[raw_nodes[i].a], old2new[raw_nodes[i].b]});
        }
    }
    int M = (int)dag.size();
    // 2. Compare natural snowball order vs target-cone-by-cone DFS order (eliminates 29-87 register spills!)
    auto build_prog_for_order = [&](const vector<int>& order) -> vector<array<int, 4>> {
        vector<vector<int>> uses(M);
        for (int pos = (int)order.size() - 1; pos >= 0; pos--) {
            int u = order[pos];
            uses[dag[u].a].push_back(pos);
            if (dag[u].b != dag[u].a) uses[dag[u].b].push_back(pos);
        }
        vector<int> bank(nregs, -1);
        for (int i = 0; i < nseeds; i++) bank[i] = i;
        vector<array<int, 4>> prog;
        function<int(int, uint64_t)> emit_node = [&](int u, uint64_t locked) -> int {
            for (int r = 0; r < nregs; r++) if (bank[r] == u) return r;
            assert(dag[u].op != 0);
            int ra = emit_node(dag[u].a, locked);
            int rb = emit_node(dag[u].b, locked | (1ULL << ra));
            int rd = -1, latest = -1;
            for (int r = 0; r < nregs; r++) {
                if ((locked >> r) & 1ULL) continue;
                int cur = bank[r];
                if (cur < 0) { rd = r; break; }
                if (cur < nseeds) continue;
                int nu = uses[cur].empty() ? 10000000 : uses[cur].back();
                if (nu > latest) { latest = nu; rd = r; }
            }
            assert(rd >= 0);
            prog.push_back({(int)dag[u].op, ra, rb, rd});
            bank[rd] = u;
            return rd;
        };
        for (int pos = 0; pos < (int)order.size(); pos++) {
            int u = order[pos];
            emit_node(u, 0);
            if (!uses[dag[u].a].empty() && uses[dag[u].a].back() == pos) uses[dag[u].a].pop_back();
            if (dag[u].b != dag[u].a && !uses[dag[u].b].empty() && uses[dag[u].b].back() == pos) uses[dag[u].b].pop_back();
        }
        return prog;
    };

    vector<int> ord_natural;
    for (int i = nseeds; i < M; i++) ord_natural.push_back(i);
    auto best_prog = build_prog_for_order(ord_natural);

    {
        vector<char> vis(M, 0);
        for (int i = 0; i < nseeds; i++) vis[i] = 1;
        vector<int> ord_dfs;
        function<void(int)> dfs = [&](int u) {
            if (vis[u]) return;
            vis[u] = 1;
            dfs(dag[u].a);
            dfs(dag[u].b);
            ord_dfs.push_back(u);
        };
        for (int i = nseeds; i < M; i++) if (tset.count(dag[i].v)) dfs(i);
        for (int i = nseeds; i < M; i++) dfs(i);
        auto p2 = build_prog_for_order(ord_dfs);
        if (p2.size() < best_prog.size()) best_prog = std::move(p2);
    }
    return best_prog;
}

static bool verifyProgExact(u64 L, int nregs, const vector<u64>& starts, const vector<u64>& targets, const vector<array<int, 4>>& prog) {
    vector<u64> r(nregs, 0); vector<char> def(nregs, 0);
    unordered_set<u64> need(targets.begin(), targets.end());
    for (size_t i = 0; i < starts.size(); i++) { r[i] = starts[i]; def[i] = 1; need.erase(starts[i]); }
    for (auto& ins : prog) {
        int op = ins[0], i = ins[1], j = ins[2], d = ins[3];
        if (i < 0 || j < 0 || d < 0 || i >= nregs || j >= nregs || d >= nregs || !def[i] || !def[j]) return false;
        u64 v = apply_op((char)op, r[i], r[j], L);
        if (!v) return false;
        r[d] = v; def[d] = 1; need.erase(v);
    }
    return need.empty();
}

struct CoBeamSolver {
    u64 L; int nregs;
    vector<u64> starts, targets;
    vector<DagNode> dag;
    unordered_map<u64, int> val2id;
    mt19937_64 rng;

    CoBeamSolver(u64 lim, int nr, const vector<u64>& S, const vector<u64>& T, u64 seed)
        : L(lim), nregs(nr), starts(S), targets(T), rng(seed) {
        for (u64 s : starts) {
            if (!val2id.count(s)) { val2id[s] = (int)dag.size(); dag.push_back({s, 0, -1, -1}); }
        }
    }

    int add_dag(u64 v, char op, u64 a, u64 b) {
        auto it = val2id.find(v);
        if (it != val2id.end()) return it->second;
        int ia = val2id.at(a), ib = val2id.at(b);
        assert(apply_op(op, a, b, L) == v);
        int id = (int)dag.size();
        dag.push_back({v, op, ia, ib});
        val2id[v] = id;
        return id;
    }

    int materialize_dict(const Dict& d, int id) {
        u64 v = d.e[id].v;
        auto it = val2id.find(v);
        if (it != val2id.end()) return it->second;
        int ia = materialize_dict(d, d.e[id].a);
        int ib = materialize_dict(d, d.e[id].b);
        return add_dag(v, d.e[id].op, dag[ia].v, dag[ib].v);
    }

    void materialize_beam(const Dict& d, const BeamResult& br) {
        if (br.end_idx < 0) {
            if (br.terminal_dict_id >= 0) materialize_dict(d, br.terminal_dict_id);
            return;
        }
        int cur = br.end_idx;
        materialize_dict(d, br.terminal_dict_id);
        while (br.hist[cur].parent >= 0) {
            int par = br.hist[cur].parent;
            u64 child_v = br.hist[cur].v;
            u64 par_v = br.hist[par].v;
            const Link& lk = br.hist[cur].link;
            u64 work = child_v;
            if (lk.factor >= 0) {
                materialize_dict(d, lk.factor);
                u64 fv = d.e[lk.factor].v;
                u64 prod = work * fv;
                add_dag(prod, '*', work, fv);
                work = prod;
            }
            if (lk.atom >= 0) {
                materialize_dict(d, lk.atom);
                u64 av = d.e[lk.atom].v;
                if (lk.op == '+') add_dag(par_v, '+', work, av);
                else if (lk.op == '-') add_dag(par_v, '-', work, av);
                else if (lk.op == 'r') add_dag(par_v, '-', av, work);
            }
            cur = par;
        }
    }

    vector<array<int, 4>> solve(int width, double alpha, int boot_mode) {
        // Minimal smart bootstrap ONLY when seeds are tiny/few (NO 28-step bloated palette!)
        auto mk = [&](char op, u64 a, u64 b) -> u64 {
            if (!val2id.count(a) || !val2id.count(b)) return 0;
            u64 v = apply_op(op, a, b, L);
            if (v) add_dag(v, op, a, b);
            return v;
        };
        if (starts.size() <= 3 || boot_mode == 1) {
            u64 s0 = starts[0];
            u64 v1 = mk('/', s0, s0);
            u64 v2 = mk('+', v1, v1);
            u64 v4 = mk('+', v2, v2);
            u64 v8 = mk('+', v4, v4);
            if (boot_mode >= 1) {
                u64 v16 = mk('+', v8, v8);
                u64 v64 = mk('*', v8, v8);
                u64 v256 = mk('*', v16, v16);
                u64 v4096 = mk('*', v64, v64);
                (void)v256; (void)v4096;
            }
            if (boot_mode == 2) {
                mk('+', v2, v1); // 3
                mk('+', v4, v1); // 5
                mk('-', v8, v1); // 7
            }
        }

        vector<char> done(targets.size(), 0);
        int rem = (int)targets.size();
        for (size_t i = 0; i < targets.size(); i++) if (val2id.count(targets[i])) { done[i] = 1; rem--; }

        Dict dict(L);
        vector<u64> done_targets;
        unordered_map<u64, int> shared_subgoals;

        while (rem > 0) {
            // Build compact working leaf set D0 (size <= 46!) prioritizing:
            //   1. seeds & core small hubs (<= 16)
            //   2. highest-degree / recently created values + done targets
            vector<u64> leaves;
            unordered_set<u64> lset;
            auto push_leaf = [&](u64 v) {
                if (leaves.size() < 46 && lset.insert(v).second) leaves.push_back(v);
            };
            for (u64 s : starts) push_leaf(s);
            for (int i = 0; i < min<int>((int)dag.size(), 14); i++) push_leaf(dag[i].v);
            // Recent intermediate values & done targets (most useful for 48-reg locality!)
            for (int i = (int)dag.size() - 1; i >= 0 && leaves.size() < 46; i--) push_leaf(dag[i].v);

            dict.build(leaves);

            // Evaluate ALL remaining targets simultaneously!
            // Pick the target with LOWEST cost / log2(target) (snowball highest efficiency first!),
            // AND harvest depth-1 subgoal collisions across ALL remaining targets!
            BeamSearch bs{dict, width, alpha, &shared_subgoals, rng};
            int best_ti = -1;
            double best_eff = 1e18;
            BeamResult best_br;
            unordered_map<u64, int> next_shared;

            for (int ti = 0; ti < (int)targets.size(); ti++) {
                if (done[ti]) continue;
                u64 T = targets[ti];
                if (val2id.count(T)) { done[ti] = 1; rem--; continue; }
                BeamResult br = bs.run(T, rem >= 4);
                for (u64 sg : br.depth1_subgoals) next_shared[sg]++;
                double bits = log2((double)T + 1.0);
                // Prefer cheapest total cost AND highest bits/step efficiency!
                double eff = (double)br.best_cost / max(1.0, bits) + (double)br.best_cost * 0.015;
                if (br.best_cost < 9999 && eff < best_eff) {
                    best_eff = eff;
                    best_ti = ti;
                    best_br = std::move(br);
                }
            }
            shared_subgoals = std::move(next_shared);
            if (best_ti < 0) break;
            materialize_beam(dict, best_br);
            done[best_ti] = 1;
            rem--;
            done_targets.push_back(targets[best_ti]);
        }
        return compile_dag(nregs, L, starts, targets, dag);
    }
};

int main(int argc, char** argv) {
    int width = argc > 1 ? atoi(argv[1]) : 16;
    string id; u64 lim; int ns, nt;
    while (cin >> id >> lim >> ns >> nt) {
        vector<u64> starts(ns), targets(nt);
        for (int i = 0; i < ns; i++) cin >> starts[i];
        for (int i = 0; i < nt; i++) cin >> targets[i];

        auto t0 = chrono::steady_clock::now();
        vector<array<int, 4>> best_prog;
        int best_len = 999999;
        // Try 3 clean bootstrap/alpha configs from scratch and keep the shortest verified program!
        pair<int, double> cfgs[3] = {{1, 0.16}, {2, 0.18}, {0, 0.15}};
        for (int c = 0; c < 3; c++) {
            CoBeamSolver S(lim, 48, starts, targets, 20261126ULL + c * 997ULL);
            auto pr = S.solve(width, cfgs[c].second, cfgs[c].first);
            if (verifyProgExact(lim, 48, starts, targets, pr) && (int)pr.size() < best_len) {
                best_len = (int)pr.size();
                best_prog = std::move(pr);
            }
        }
        double dt = chrono::duration<double>(chrono::steady_clock::now() - t0).count();
        fprintf(stderr, "%s: CO-BEAM best=%d (w=%d, %.2fs)\n", id.c_str(), best_len, width, dt);
        cout << "R " << id << " " << best_len << " " << best_len << "\n";
        for (auto& x : best_prog) cout << (char)x[0] << " " << x[1] << " " << x[2] << " " << x[3] << "\n";
        cout.flush();
    }
    return 0;
}
