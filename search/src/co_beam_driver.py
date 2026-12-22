"""co_beam_driver.py — fresh from-scratch lineages (co_beam constructor) polished with elfopt LNS.
usage: python src/co_beam_driver.py <width> <minutes>
For each puzzle: run co_beam (fresh lineage), then run elfopt --time 20 to polish it,
merge any strictly-shorter program into work/best.csv.
"""
import json, os, random, subprocess, sys, time, csv
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path[:0] = [ROOT + "/src"]
from elf import load_puzzles, read_submission, replay, best_lock
from pfmt import encode, parse_results

width = sys.argv[1] if len(sys.argv) > 1 else '8'
minutes = float(sys.argv[2]) if len(sys.argv) > 2 else 60.0
P = load_puzzles(); BEST = ROOT + "/work/best.csv"
focal = json.load(open(ROOT + "/work/focal_gaps.json")) if os.path.exists(ROOT + "/work/focal_gaps.json") else {}
_b0 = read_submission(BEST)
order = sorted(P, key=lambda k: (-focal.get(k, 0), -len(_b0[k])))
ids = [k for k in order if k in focal]
rng = random.Random()
end = time.time() + minutes * 60
wins = 0; tried = 0
while time.time() < end:
    rng.shuffle(ids)
    for k in ids:
        if time.time() >= end: break
        p = P[k]
        line = f"{p.id} {p.limit} {len(p.starts)} {len(p.targets)} " + " ".join(map(str, p.starts)) + " " + " ".join(map(str, p.targets)) + "\n"
        try:
            r = subprocess.run([ROOT + "/bin/co_beam", str(width)], input=line, capture_output=True, text=True, timeout=120)
        except Exception: continue
        got = parse_results(r.stdout)
        if k not in got: continue
        fresh = got[k]
        try: replay(p, fresh)
        except Exception: continue
        tried += 1
        # polish fresh with elfopt LNS
        try:
            r2 = subprocess.run([ROOT + "/bin/elfopt", "--time", "15", "--eq", "0.3", "--kicks", "500", "--kslack", "2"],
                                input=encode(p, fresh), capture_output=True, text=True, timeout=120)
        except Exception:
            r2 = None
        cands = [fresh]
        if r2 is not None:
            g2 = parse_results(r2.stdout)
            if k in g2: cands.append(g2[k])
        for cand in cands:
            try: n = replay(p, cand)
            except Exception: continue
            with best_lock():
                cur = read_submission(BEST)
                if n < len(cur[k]):
                    cur[k] = cand
                    tmp = BEST + ".cob"
                    with open(tmp, 'w', newline='') as fh:
                        w = csv.writer(fh); w.writerow(['id', 'program'])
                        for p2 in P: w.writerow([p2, json.dumps(cur[p2], separators=(',', ':'))])
                    os.replace(tmp, BEST)
                    with open(ROOT + "/work/history.csv", "a") as f:
                        f.write(f"{time.time():.0f},co_beam,{sum(len(v) for v in cur.values())}\n")
                    print(f"[{time.strftime('%H:%M:%S')}] COBEAM WIN {k} {len(cur[k])}->{n} (fresh {len(fresh)})", flush=True)
                    wins += 1
        print(f"[{time.strftime('%H:%M:%S')}] co_beam {k} fresh={len(fresh)} bks={len(read_submission(BEST)[k])} | tried={tried} wins={wins}", flush=True)
