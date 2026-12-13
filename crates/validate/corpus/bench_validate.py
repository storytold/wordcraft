#!/usr/bin/env python3
"""Run per-class single-file benchmarks for wordcraft-validate (#8122).

Measures eleven classes in isolated subprocesses so peak RSS (ru_maxrss) is
uncontaminated across classes:
  1. fixtures                          - committed crates/validate/corpus/calibration/*.docx
  2. midsize                           - stress corpus generated via gen_stress.py --all
  3. large-media                       - generated ~150 MB media-heavy .docx via gen_large_media.py
  4. large-media-mismatched            - same ~150 MB media-heavy .docx with all 30 media payloads'
                                         first 4 bytes replaced by '????' (valid CRCs)
  5. large-media-mismatched-tiff-alt   - 15 pairs of 10 MB ordinary mismatches alternating with
                                         74-byte paused TIFFs (M3 scratch retention guard)
  6. large-media-corrupt-crc           - ~150 MB compressed PNG with flipped CRC32 (M5 guard)
  7. large-media-corrupt-final-block   - ~150 MB compressed PNG ending in invalid block 0x07 (M5 guard)
  8. large-media-corrupt-multi-3x50    - 150 MB (3 x 50 MB) level-9 corrupt-final-block PNGs (M5 multi-entry guard)
  9. large-media-corrupt-multi-5x30    - 150 MB (5 x 30 MB) level-9 corrupt-final-block PNGs (M5 multi-entry guard)
 10. large-media-corrupt-multi-5x48    - 240 MB (5 x 48 MB) level-9 corrupt-final-block PNGs (M5 multi-entry guard)
 11. large-media-corrupt-multi-10x24   - 240 MB (10 x 24 MB) level-9 corrupt-final-block PNGs (M5 multi-entry guard)

Each class reports per-class medians: wall time (ms), throughput (MB/s),
and peak RSS (MiB), plus per-file breakdown.
"""
import argparse
import glob
import json
import os
import platform
import re
import statistics
import subprocess
import sys
import tempfile


def repo_root() -> str:
    return os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))


def run_bench_with_rss(bench_bin: str, files: list, warmup: int, iters: int, mode: str) -> dict:
    cmd = [
        bench_bin,
        "--warmup",
        str(warmup),
        "--iters",
        str(iters),
        "--mode",
        mode,
        "--json",
        *files,
    ]
    is_macos = platform.system() == "Darwin"
    if is_macos:
        wrapped = ["/usr/bin/time", "-l", *cmd]
    else:
        wrapped = ["/usr/bin/time", "-v", *cmd]

    proc = subprocess.run(wrapped, capture_output=True, text=True, check=True)
    peak_rss_bytes = None
    if is_macos:
        m = re.search(r"^\s*(\d+)\s+maximum resident set size", proc.stderr, re.MULTILINE)
        if m:
            peak_rss_bytes = int(m.group(1))
    else:
        m = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", proc.stderr)
        if m:
            peak_rss_bytes = int(m.group(1)) * 1024

    data = json.loads(proc.stdout)
    entries = data["files"]
    wall_ms_vals = [e["median_ns"] / 1e6 for e in entries]
    tp_vals = [e["throughput_mb_s"] for e in entries]
    total_bytes = sum(e["bytes"] for e in entries)
    total_wall_ms = sum(wall_ms_vals)

    return {
        "count": len(entries),
        "total_bytes": total_bytes,
        "median_wall_ms": statistics.median(wall_ms_vals),
        "median_throughput_mb_s": statistics.median(tp_vals),
        "aggregate_throughput_mb_s": (total_bytes / (total_wall_ms / 1e3) / 1e6) if total_wall_ms > 0 else 0.0,
        "peak_rss_bytes": peak_rss_bytes,
        "peak_rss_mib": (peak_rss_bytes / (1024 * 1024)) if peak_rss_bytes is not None else None,
        "files": entries,
    }


BENCH_CLASSES = (
    "fixtures",
    "midsize",
    "large-media",
    "large-media-mismatched",
    "large-media-mismatched-tiff-alt",
    "large-media-corrupt-crc",
    "large-media-corrupt-final-block",
    "large-media-corrupt-multi-3x50",
    "large-media-corrupt-multi-5x30",
    "large-media-corrupt-multi-5x48",
    "large-media-corrupt-multi-10x24",
)


def format_markdown(results: dict, meta: dict) -> str:
    lines = [
        f"# wordcraft-validate Single-File Benchmark ({meta['label']})",
        "",
        f"- Commit: `{meta['commit']}`",
        f"- Mode: `{meta['mode']}`",
        f"- Host: `{meta['host']}`",
        "",
        "## Per-Class Medians",
        "",
        "| Class | Files | Total Size | Median Wall (ms) | Median Throughput (MB/s) | Aggregate (MB/s) | Peak RSS (MiB) |",
        "|---|---:|---:|---:|---:|---:|---:|",
    ]
    for cls in BENCH_CLASSES:
        r = results[cls]
        rss_s = f"{r['peak_rss_mib']:.2f}" if r["peak_rss_mib"] is not None else "n/a"
        lines.append(
            f"| `{cls}` | {r['count']} | {r['total_bytes'] / 1e6:.2f} MB | "
            f"{r['median_wall_ms']:.3f} | {r['median_throughput_mb_s']:.2f} | "
            f"{r['aggregate_throughput_mb_s']:.2f} | {rss_s} |"
        )
    lines.append("")
    for cls in BENCH_CLASSES:
        r = results[cls]
        rss_label = f"{r['peak_rss_mib']:.2f} MiB" if r["peak_rss_mib"] is not None else "n/a"
        lines.append(f"## Class: `{cls}` (Peak RSS: {rss_label})")
        lines.append("")
        lines.append("| File | Size (B) | Median Wall (ms) | Throughput (MB/s) | Verdict | Findings | Notes |")
        lines.append("|---|---:|---:|---:|---|---:|---:|")
        for f in r["files"]:
            lines.append(
                f"| `{f['name']}` | {f['bytes']:,} | {f['median_ns'] / 1e6:.3f} | "
                f"{f['throughput_mb_s']:.2f} | `{f['verdict']}` | {f['findings']} | {f['notes']} |"
            )
        lines.append("")
    return "\n".join(lines)


def ensure_large_media_file(
    root: str,
    path: str,
    target_mb: float,
    variant: str = "valid",
    pairs: int = 15,
    parts: int = 30,
    compress_level: int = None,
) -> None:
    meta_path = path + ".meta.json"
    want = {
        "target_mb": float(target_mb),
        "parts": int(parts),
        "seed": 8122,
        "variant": variant,
        "pairs": int(pairs),
    }
    if compress_level is not None:
        want["compress_level"] = int(compress_level)
    if os.path.isfile(path) and os.path.isfile(meta_path):
        try:
            with open(meta_path, encoding="utf-8") as f:
                have = json.load(f)
            if (
                isinstance(have, dict)
                and all(have.get(k) == v for k, v in want.items())
                and have.get("file_bytes") == os.path.getsize(path)
            ):
                return
        except (OSError, ValueError):
            pass
    cmd = [
        sys.executable,
        os.path.join(root, "crates/validate/corpus/gen_large_media.py"),
        "--out",
        path,
        "--target-mb",
        str(target_mb),
        "--parts",
        str(parts),
        "--variant",
        variant,
        "--pairs",
        str(pairs),
    ]
    if compress_level is not None:
        cmd.extend(["--compress-level", str(compress_level)])
    subprocess.run(cmd, check=True)
    record = dict(want)
    record["file_bytes"] = os.path.getsize(path)
    with open(meta_path, "w", encoding="utf-8") as f:
        json.dump(record, f, indent=2, sort_keys=True)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--bin", help="path to compiled perf_bench binary (defaults to target/release/examples/perf_bench)")
    ap.add_argument("--workdir", help="directory to store generated midsize and large-media inputs (default: temp dir)")
    ap.add_argument("--keep-workdir", action="store_true", help="keep generated files when using a temp dir")
    ap.add_argument("--mode", choices=("path", "bytes"), default="path")
    ap.add_argument("--fixtures-iters", type=int, default=15)
    ap.add_argument("--midsize-iters", type=int, default=7)
    ap.add_argument("--large-iters", type=int, default=3)
    ap.add_argument("--large-mb", type=float, default=150.0)
    ap.add_argument("--label", default="run")
    ap.add_argument("--out-md", help="write Markdown report to this path")
    ap.add_argument("--out-json", help="write JSON report to this path")
    args = ap.parse_args(argv)

    root = repo_root()
    bench_bin = args.bin or os.path.join(root, "target", "release", "examples", "perf_bench")
    if not os.path.isfile(bench_bin):
        sys.exit(f"perf_bench binary not found at {bench_bin}; build with: cargo build --release -p wordcraft-validate --example perf_bench")

    tmp_ctx = None
    if args.workdir:
        workdir = args.workdir
        os.makedirs(workdir, exist_ok=True)
    else:
        if args.keep_workdir:
            # mkdtemp has no finalizer: the directory and its generated inputs
            # must survive main() returning when the user asked to keep them.
            workdir = tempfile.mkdtemp(prefix="wc-validate-bench-")
        else:
            tmp_ctx = tempfile.TemporaryDirectory(prefix="wc-validate-bench-")
            workdir = tmp_ctx.name

    try:
        midsize_dir = os.path.join(workdir, "midsize")
        mb_tag = f"{args.large_mb:g}mb"
        large_path = os.path.join(workdir, f"large-media-{mb_tag}.docx")
        mismatched_path = os.path.join(workdir, f"large-media-mismatched-{mb_tag}.docx")
        tiff_alt_path = os.path.join(workdir, "large-media-mismatched-tiff-alt-15pairs.docx")
        corrupt_crc_path = os.path.join(workdir, f"large-media-corrupt-crc-{mb_tag}.docx")
        corrupt_final_path = os.path.join(workdir, f"large-media-corrupt-final-block-{mb_tag}.docx")
        corrupt_multi_3x50_path = os.path.join(workdir, "large-media-corrupt-multi-150mb-3x50-l9.docx")
        corrupt_multi_5x30_path = os.path.join(workdir, "large-media-corrupt-multi-150mb-5x30-l9.docx")
        corrupt_multi_5x48_path = os.path.join(workdir, "large-media-corrupt-multi-240mb-5x48-l9.docx")
        corrupt_multi_10x24_path = os.path.join(workdir, "large-media-corrupt-multi-240mb-10x24-l9.docx")

        if not (os.path.isdir(midsize_dir) and len(glob.glob(os.path.join(midsize_dir, "*.docx"))) == 10):
            subprocess.run(
                [sys.executable, os.path.join(root, "crates/validate/corpus/gen_stress.py"), "--all", "--outdir", midsize_dir],
                check=True,
            )
        ensure_large_media_file(root, large_path, args.large_mb, variant="valid")
        ensure_large_media_file(root, mismatched_path, args.large_mb, variant="mismatch-magic")
        ensure_large_media_file(root, tiff_alt_path, 150.0, variant="mismatch-tiff-alternating", pairs=15)
        ensure_large_media_file(root, corrupt_crc_path, args.large_mb, variant="corrupt-crc")
        ensure_large_media_file(root, corrupt_final_path, args.large_mb, variant="corrupt-final-block")
        ensure_large_media_file(
            root, corrupt_multi_3x50_path, 150.0, variant="corrupt-final-block-multi", parts=3, compress_level=9
        )
        ensure_large_media_file(
            root, corrupt_multi_5x30_path, 150.0, variant="corrupt-final-block-multi", parts=5, compress_level=9
        )
        ensure_large_media_file(
            root, corrupt_multi_5x48_path, 240.0, variant="corrupt-final-block-multi", parts=5, compress_level=9
        )
        ensure_large_media_file(
            root, corrupt_multi_10x24_path, 240.0, variant="corrupt-final-block-multi", parts=10, compress_level=9
        )

        fixtures_files = sorted(glob.glob(os.path.join(root, "crates/validate/corpus/calibration/*.docx")))
        midsize_files = sorted(glob.glob(os.path.join(midsize_dir, "*.docx")))
        large_files = [large_path]
        mismatched_files = [mismatched_path]

        results = {
            "fixtures": run_bench_with_rss(bench_bin, fixtures_files, warmup=3, iters=args.fixtures_iters, mode=args.mode),
            "midsize": run_bench_with_rss(bench_bin, midsize_files, warmup=1, iters=args.midsize_iters, mode=args.mode),
            "large-media": run_bench_with_rss(bench_bin, large_files, warmup=1, iters=args.large_iters, mode=args.mode),
            "large-media-mismatched": run_bench_with_rss(bench_bin, mismatched_files, warmup=1, iters=args.large_iters, mode=args.mode),
            "large-media-mismatched-tiff-alt": run_bench_with_rss(bench_bin, [tiff_alt_path], warmup=1, iters=args.large_iters, mode=args.mode),
            "large-media-corrupt-crc": run_bench_with_rss(bench_bin, [corrupt_crc_path], warmup=1, iters=args.large_iters, mode=args.mode),
            "large-media-corrupt-final-block": run_bench_with_rss(bench_bin, [corrupt_final_path], warmup=1, iters=args.large_iters, mode=args.mode),
            "large-media-corrupt-multi-3x50": run_bench_with_rss(bench_bin, [corrupt_multi_3x50_path], warmup=1, iters=args.large_iters, mode=args.mode),
            "large-media-corrupt-multi-5x30": run_bench_with_rss(bench_bin, [corrupt_multi_5x30_path], warmup=1, iters=args.large_iters, mode=args.mode),
            "large-media-corrupt-multi-5x48": run_bench_with_rss(bench_bin, [corrupt_multi_5x48_path], warmup=1, iters=args.large_iters, mode=args.mode),
            "large-media-corrupt-multi-10x24": run_bench_with_rss(bench_bin, [corrupt_multi_10x24_path], warmup=1, iters=args.large_iters, mode=args.mode),
        }

        commit = subprocess.check_output(["git", "rev-parse", "--short=12", "HEAD"], cwd=root, text=True).strip()
        meta = {
            "label": args.label,
            "commit": commit,
            "mode": args.mode,
            "host": f"{platform.system()} {platform.machine()}",
        }
        md = format_markdown(results, meta)
        print(md)
        if args.out_md:
            os.makedirs(os.path.dirname(os.path.abspath(args.out_md)), exist_ok=True)
            with open(args.out_md, "w", encoding="utf-8") as f:
                f.write(md + "\n")
        if args.out_json:
            os.makedirs(os.path.dirname(os.path.abspath(args.out_json)), exist_ok=True)
            with open(args.out_json, "w", encoding="utf-8") as f:
                json.dump({"meta": meta, "results": results}, f, indent=2)
    finally:
        if tmp_ctx is not None and not args.keep_workdir:
            tmp_ctx.cleanup()
    return 0


if __name__ == "__main__":
    sys.exit(main())
