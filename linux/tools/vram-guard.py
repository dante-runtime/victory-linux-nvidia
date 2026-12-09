#!/usr/bin/env python3
"""vram-guard.py -- kill the title before VRAM exhaustion wedges the GPU.

On 8 GB cards this title allocates until the card is full, the driver returns
NV_ERR_NO_MEMORY, and `nvidia-modeset/kthread_q` plus everything compositing
goes into uninterruptible sleep: the desktop dies for good and only a reboot
clears it. The title itself is only a nuisance; the wedged desktop is the
damage. This watchdog reads the card's real usage and ends the title *before*
the allocator gets that far, so the session survives.

  vram-guard.py --limit-mb 7400 --count 3 --interval 1
  vram-guard.py --cmd 'cat /tmp/fake-vram' --limit-mb 100   # testing

Exits when the title is gone, when it trips, or when --duration elapses.
Everything it decides goes to --log so a tripped run can be read afterwards.
"""
import argparse
import os
import signal
import subprocess
import sys
import time

DEFAULT_CMD = "nvidia-smi --query-gpu=memory.used --format=csv,noheader,nounits"
# Matches the title's process without matching this script or the shell that
# launched it: a bracket in the first character keeps `pgrep -f` honest.
TITLE_PATTERNS = ("victor[y].exe run", "gam[e]_scarlett_master.exe")


def log(path, msg):
    line = f"{time.strftime('%Y-%m-%dT%H:%M:%S')} {msg}"
    print(line, flush=True)
    if path:
        try:
            with open(path, "a") as fh:
                fh.write(line + "\n")
        except OSError:
            pass


def title_pids():
    pids = []
    for pat in TITLE_PATTERNS:
        out = subprocess.run(["pgrep", "-f", pat], capture_output=True, text=True)
        pids += [int(x) for x in out.stdout.split() if x.strip().isdigit()]
    return [p for p in set(pids)]


def read_mb(cmd, timeout=5):
    """(used MB or None, seconds the query took). A query that takes seconds or
    fails is the first outward sign of the driver wedging: the allocator is
    already failing inside it, long before the screen stops."""
    t0 = time.time()
    try:
        out = subprocess.run(cmd, shell=True, capture_output=True, text=True,
                             timeout=timeout)
        took = time.time() - t0
        if out.returncode != 0:
            return None, took
        first = out.stdout.strip().splitlines()[0].strip()
        return float(first.split(",")[0]), took
    except (subprocess.TimeoutExpired, ValueError, IndexError):
        return None, time.time() - t0


NVRM = os.environ.get("VRAM_GUARD_NVRM_CMD",
    "sudo -n dmesg -T 2>/dev/null | grep -cE 'NV_ERR_NO_MEMORY|Xid'")


def nvrm_count(timeout=5):
    """How many driver fault lines the kernel has logged, or None if unreadable."""
    try:
        out = subprocess.run(NVRM, shell=True, capture_output=True, text=True, timeout=timeout)
        return int(out.stdout.strip() or 0) if out.returncode == 0 else None
    except (subprocess.TimeoutExpired, ValueError):
        return None


def kill_title(grace=6.0):
    pids = title_pids()
    if not pids:
        return False
    for pid in pids:
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError:
            pass
    deadline = time.time() + grace
    while time.time() < deadline:
        if not title_pids():
            return True
        time.sleep(0.5)
    for pid in title_pids():
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass
    return True


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--limit-mb", type=float, default=8000.0)
    ap.add_argument("--count", type=int, default=3,
                    help="consecutive readings at or over the limit before acting")
    ap.add_argument("--interval", type=float, default=1.0)
    ap.add_argument("--duration", type=float, default=6 * 3600.0)
    ap.add_argument("--cmd", default=DEFAULT_CMD)
    ap.add_argument("--log", default="")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--slow", type=float, default=2.0,
                    help="seconds an nvidia-smi query may take before it counts as distress")
    ap.add_argument("--nvrm", action="store_true",
                    help="also watch the kernel log for NV_ERR_NO_MEMORY / Xid (needs passwordless dmesg)")
    args = ap.parse_args()

    log(args.log, f"guard up: limit {args.limit_mb:.0f} MB, {args.count} readings, every {args.interval}s")
    hot = 0
    blind = 0
    nvrm_base = None
    peak = 0.0
    t0 = time.time()
    seen_title = False

    while time.time() - t0 < args.duration:
        # The title first: a query that never answers must not be mistaken for
        # "nothing to watch", or the guard sits blind through a wedge.
        if not title_pids():
            if seen_title:
                log(args.log, f"title gone; peak {peak:.0f} MB")
                return 0
            time.sleep(args.interval)
            continue
        seen_title = True

        used, took = read_mb(args.cmd)
        if used is not None and took > args.slow:
            log(args.log, f"nvidia-smi took {took:.1f}s (over {args.slow:.1f}) - driver is thrashing; ending the title")
            if not args.dry_run:
                kill_title()
            return 4

        if args.nvrm:
            faults = nvrm_count()
            if faults is not None:
                if nvrm_base is None:
                    nvrm_base = faults
                elif faults > nvrm_base:
                    log(args.log, f"driver logged {faults - nvrm_base} new OOM/Xid line(s) - ending the title")
                    if not args.dry_run:
                        kill_title()
                    return 5

        if used is None:
            blind += 1
            if blind >= 3:
                # nvidia-smi itself not answering: the driver is already wedged.
                log(args.log, "nvidia-smi stopped answering - driver likely wedged; killing the title")
                if not args.dry_run:
                    kill_title()
                return 3
            time.sleep(args.interval)
            continue
        blind = 0
        peak = max(peak, used)

        if used >= args.limit_mb:
            hot += 1
            log(args.log, f"{used:.0f} MB used (>= {args.limit_mb:.0f}), reading {hot} of {args.count}")
            if hot >= args.count:
                log(args.log, f"tripping at {used:.0f} MB: ending the title to keep the desktop")
                if args.dry_run:
                    log(args.log, "dry run: not killing")
                    return 2
                kill_title()
                log(args.log, f"killed; peak {peak:.0f} MB")
                return 2
        else:
            hot = 0
        time.sleep(args.interval)

    log(args.log, f"duration reached; peak {peak:.0f} MB")
    return 0


if __name__ == "__main__":
    sys.exit(main())
