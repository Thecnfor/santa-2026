#!/usr/bin/env python3
"""Convert the verified BKS CSV to HyperWalk pfmt and import verified R records."""
import argparse
import csv
import json
from pathlib import Path


def records(path):
    with open(path, newline="") as f:
        yield from csv.DictReader(f)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["export", "import"])
    parser.add_argument("input", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--puzzles", type=Path, default=Path("data/raw/puzzles.csv"))
    parser.add_argument("--variants-out", type=Path)
    parser.add_argument("--gaps", type=Path, default=Path("data/meta/target_lengths.csv"))
    parser.add_argument("--limit", type=int, default=0)
    parser.add_argument("--split-dir", type=Path)
    parser.add_argument("--pool", type=Path)
    parser.add_argument("--variants", type=int, default=0)
    args = parser.parse_args()
    if args.mode == "export":
        with open(args.gaps, newline="") as f:
            gaps = {r["id"]: int(r["gap"]) for r in csv.DictReader(f)}
        selected = set()
        if args.limit:
            selected = {i for i, _ in sorted(gaps.items(), key=lambda kv: (-kv[1], kv[0]))[:args.limit]}
        programs = {r["id"]: json.loads(r["program"]) for r in records("data/bks/best_submission.csv")}
        best = {r["id"]: json.loads(r["program"]) for r in records("data/bks/best_submission.csv")}
        if args.variants:
            args.split_dir.mkdir(parents=True, exist_ok=True)
            pool = json.loads(args.pool.read_text()) if args.pool else {}
            for row in records(args.puzzles):
                pid = row["id"]
                if selected and pid not in selected:
                    continue
                starts = json.loads(row["starting_values"])
                targets = json.loads(row["targets"])
                choices = [best[pid]]
                choices += pool.get(pid, [])[:args.variants]
                with (args.split_dir / f"{pid}.variants").open("w") as out:
                    for prog in choices:
                        out.write(f'P {pid} {len(starts)} {" ".join(map(str, starts))} {len(targets)} {" ".join(map(str, targets))} {row["value_limit"]} {row["registers"]} {len(prog)}\n')
                        for op, a, b, d in prog:
                            out.write(f"{op} {a} {b} {d}\n")
        if args.split_dir:
            args.split_dir.mkdir(parents=True, exist_ok=True)
            current = None
            stream = None
            for row in records(args.puzzles):
                if stream:
                    stream.close()
                pid = row["id"]
                if selected and pid not in selected:
                    stream = None
                    continue
                stream = (args.split_dir / f"{pid}.pfmt").open("w")
                starts = json.loads(row["starting_values"])
                targets = json.loads(row["targets"])
                prog = programs[pid]
                stream.write(f'P {pid} {len(starts)} {" ".join(map(str, starts))} {len(targets)} {" ".join(map(str, targets))} {row["value_limit"]} {row["registers"]} {len(prog)}\n')
                for op, a, b, d in prog:
                    stream.write(f"{op} {a} {b} {d}\n")
            if stream:
                stream.close()
            return
        with open(args.output, "w") as out:
            for row in records(args.puzzles):
                pid = row["id"]
                if selected and pid not in selected:
                    continue
                starts = json.loads(row["starting_values"])
                targets = json.loads(row["targets"])
                prog = programs[pid]
                out.write(f'P {pid} {len(starts)} {" ".join(map(str, starts))} {len(targets)} {" ".join(map(str, targets))} {row["value_limit"]} {row["registers"]} {len(prog)}\n')
                for op, a, b, d in prog:
                    out.write(f"{op} {a} {b} {d}\n")
        return
    programs = {r["id"]: json.loads(r["program"]) for r in records(args.input)}
    pending = None
    pending_tag = None
    improved = []
    variants = {}
    for line in args.output.read_text().splitlines():
        parts = line.split()
        if parts and parts[0] in ("R", "V") and len(parts) == 4:
            pending = parts[1]
            pending_tag = parts[0]
            if pending_tag == "R":
                improved.append((pending, []))
            else:
                variants[pending] = []
        elif pending and pending_tag and len(parts) == 4:
            if pending_tag == "R":
                improved[-1][1].append([parts[0], int(parts[1]), int(parts[2]), int(parts[3])])
            else:
                variants[pending].append([parts[0], int(parts[1]), int(parts[2]), int(parts[3])])
    if args.variants_out:
        args.variants_out.write_text(json.dumps(variants, separators=(",", ":")))
    out_path = args.input
    with out_path.open("w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(["id", "program"])
        for pid in sorted(set(programs) | {i for i, _ in improved}):
            prog = programs.get(pid)
            for rid, candidate in improved:
                if rid == pid and (prog is None or len(candidate) < len(prog)):
                    prog = candidate
            if prog is not None:
                writer.writerow([pid, json.dumps(prog, separators=(",", ":"))])


if __name__ == "__main__":
    main()
