#!/usr/bin/env python3
"""High-precision macOS CPU, per-thread, wakeup, memory, and frame profiler for DAW.

Uses `proc_pidinfo` (PROC_PIDTASKINFO, PROC_PIDLISTTHREADS, PROC_PIDTHREADINFO)
and `proc_pid_rusage` (RUSAGE_INFO_V4) via libSystem with `mach_timebase_info`
for exact user/system CPU%, per-thread attribution, interrupt wakeups/sec, and
Activity Monitor `phys_footprint` memory usage.
"""

import argparse
import ctypes
import os
import signal
import struct
import subprocess
import sys
import tempfile
import time

libproc = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
libproc.proc_pidinfo.argtypes = [
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_uint64,
    ctypes.c_void_p,
    ctypes.c_int,
]
libproc.proc_pidinfo.restype = ctypes.c_int
libproc.proc_pid_rusage.argtypes = [
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_void_p,
]
libproc.proc_pid_rusage.restype = ctypes.c_int

PROC_PIDTASKINFO = 4
PROC_PIDTHREADINFO = 5
PROC_PIDLISTTHREADS = 6
RUSAGE_INFO_V4 = 4


class MachTimebaseInfo(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


_tb = MachTimebaseInfo()
libproc.mach_timebase_info(ctypes.byref(_tb))
TICKS_TO_NS = _tb.numer / _tb.denom


def read_task_info(pid):
    buf = ctypes.create_string_buffer(96)
    ret = libproc.proc_pidinfo(pid, PROC_PIDTASKINFO, 0, buf, 96)
    if ret != 96:
        return None
    raw = buf.raw
    res_bytes = struct.unpack_from("<Q", raw, 8)[0]
    user_ticks = struct.unpack_from("<Q", raw, 16)[0]
    sys_ticks = struct.unpack_from("<Q", raw, 24)[0]
    csw = struct.unpack_from("<i", raw, 80)[0]
    return {
        "user_ns": user_ticks * TICKS_TO_NS,
        "sys_ns": sys_ticks * TICKS_TO_NS,
        "res_mb": res_bytes / (1024 * 1024),
        "csw": csw,
    }


def read_rusage(pid):
    buf = ctypes.create_string_buffer(296)
    ret = libproc.proc_pid_rusage(pid, RUSAGE_INFO_V4, buf)
    if ret != 0:
        return None
    raw = buf.raw
    user_ticks = struct.unpack_from("<Q", raw, 16)[0]
    sys_ticks = struct.unpack_from("<Q", raw, 24)[0]
    idle_wk = struct.unpack_from("<Q", raw, 32)[0]
    int_wk = struct.unpack_from("<Q", raw, 40)[0]
    footprint = struct.unpack_from("<Q", raw, 72)[0]
    return {
        "user_ns": user_ticks * TICKS_TO_NS,
        "sys_ns": sys_ticks * TICKS_TO_NS,
        "idle_wk": idle_wk,
        "int_wk": int_wk,
        "footprint_mb": footprint / (1024 * 1024),
    }


def read_threads(pid):
    max_threads = 128
    tids = (ctypes.c_uint64 * max_threads)()
    ret = libproc.proc_pidinfo(
        pid, PROC_PIDLISTTHREADS, 0, tids, ctypes.sizeof(tids)
    )
    if ret <= 0:
        return {}
    count = ret // 8
    out = {}
    tbuf = ctypes.create_string_buffer(112)
    for i in range(count):
        tid = tids[i]
        r = libproc.proc_pidinfo(pid, PROC_PIDTHREADINFO, tid, tbuf, 112)
        if r == 112:
            raw = tbuf.raw
            u_ns = struct.unpack_from("<Q", raw, 0)[0]
            s_ns = struct.unpack_from("<Q", raw, 8)[0]
            name_raw = raw[48:112].split(b"\x00", 1)[0]
            name = name_raw.decode("utf-8", errors="replace") or f"tid-{tid}"
            out[tid] = {"name": name, "user_ns": u_ns, "sys_ns": s_ns}
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", default="target/release/daw")
    parser.add_argument("--song", default=None, help="Path to .daw project file")
    parser.add_argument("--mode", choices=["playing", "idle"], default="playing")
    parser.add_argument("--window", type=float, default=6.0)
    parser.add_argument("--settle", type=float, default=2.0)
    parser.add_argument("--sample", type=int, default=0, help="Run macOS `sample` for N seconds")
    parser.add_argument("--force-display", action="store_true", help="Enable DAW_FORCE_DISPLAY=1")
    parser.add_argument("--bench-audio", action="store_true", help="Run offline audio benchmark and exit")
    parser.add_argument("--bench-seconds", type=float, default=10.0)
    parser.add_argument("--block-size", type=int, default=512, help="Frames per block of --bench-audio")
    parser.add_argument("--threads", type=int, default=1, help="Threads that render in --bench-audio")
    parser.add_argument("--live", action="store_true", help="Play --bench-audio on the output device")
    parser.add_argument("--device-work", type=int, default=0, help="Give every track of --bench-audio a busy device, e.g. 200")
    parser.add_argument("--bench-interaction", choices=["scroll_arr", "zoom_arr", "drag_clip", "scroll_mixer", "piano_roll"], default=None)
    parser.add_argument("--no-stats", action="store_true")
    parser.add_argument("--window-size", default=None, help="Window size WxH in points, e.g. 2560x1400")
    parser.add_argument("--bench-steps", type=int, default=None, help="Interaction benchmark step count (default 120)")
    args = parser.parse_args()

    song = os.path.expanduser(args.song) if args.song else None

    if args.bench_audio:
        if not song:
            print("--bench-audio requires --song", file=sys.stderr)
            return 2
        res = subprocess.run(
            [
                args.bin, "--bench-audio", song, "--seconds", str(args.bench_seconds),
                "--block-size", str(args.block_size), "--device-work", str(args.device_work),
                "--threads", str(args.threads),
                *(["--live"] if args.live else []),
            ],
            check=False,
            env={"DAW_SILENT_OUTPUT": "1", **os.environ},
        )
        return res.returncode

    tmpdir = tempfile.mkdtemp(prefix="daw-prof-")
    ready_path = os.path.join(tmpdir, "ready")
    stats_path = os.path.join(tmpdir, "stats.txt")
    log_path = os.path.join(tmpdir, "app.log")

    env = os.environ.copy()
    env.setdefault("DAW_NO_ACTIVATE", "1")
    env.setdefault("DAW_SILENT_OUTPUT", "1")
    if song:
        env["DAW_OPEN"] = song
    env["DAW_READY"] = ready_path
    if args.window_size:
        env["DAW_WINDOW_SIZE"] = args.window_size
    if args.bench_steps:
        env["DAW_BENCH_STEPS"] = str(args.bench_steps)
    if not args.no_stats:
        env["DAW_STATS"] = stats_path
    if args.bench_interaction:
        env["DAW_BENCH_INTERACTION"] = args.bench_interaction
        env["DAW_FORCE_DISPLAY"] = "1"
    else:
        if args.mode == "playing":
            env["DAW_PLAY"] = "1"
        else:
            env.pop("DAW_PLAY", None)
        if args.force_display:
            env["DAW_FORCE_DISPLAY"] = "1"
        else:
            env.pop("DAW_FORCE_DISPLAY", None)

    log_file = open(log_path, "wb")
    proc = subprocess.Popen([args.bin], env=env, stdout=log_file, stderr=subprocess.STDOUT)
    pid = proc.pid

    try:
        if args.bench_interaction:
            deadline = time.monotonic() + 90.0
            sampled = False
            while proc.poll() is None:
                if args.sample > 0 and not sampled and os.path.exists(ready_path):
                    sampled = True
                    sample_out = os.path.join(tmpdir, "sample.txt")
                    subprocess.run(
                        ["sample", str(pid), str(args.sample), "-file", sample_out, "-mayDie"],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )
                    print(f"SAMPLE_FILE {sample_out}")
                if time.monotonic() > deadline:
                    print("Timed out waiting for interaction benchmark", file=sys.stderr)
                    proc.kill()
                    return 1
                time.sleep(0.05)
            log_file.close()
            if os.path.exists(stats_path):
                print(open(stats_path).read().strip())
            else:
                print(open(log_path).read().strip())
            return proc.returncode or 0

        deadline = time.monotonic() + 30.0
        while not os.path.exists(ready_path):
            if proc.poll() is not None:
                log_file.close()
                print(f"App exited early with {proc.returncode}", file=sys.stderr)
                print(open(log_path).read(), file=sys.stderr)
                return 1
            if time.monotonic() > deadline:
                print("Timed out waiting for DAW_READY", file=sys.stderr)
                return 1
            time.sleep(0.05)

        time.sleep(args.settle)

        t0 = time.monotonic()
        ti0 = read_task_info(pid)
        ru0 = read_rusage(pid)
        th0 = read_threads(pid)

        time.sleep(args.window)

        t1 = time.monotonic()
        ti1 = read_task_info(pid)
        ru1 = read_rusage(pid)
        th1 = read_threads(pid)

        dt_ns = (t1 - t0) * 1e9
        dt_s = t1 - t0

        user_pct = (ti1["user_ns"] - ti0["user_ns"]) / dt_ns * 100.0
        sys_pct = (ti1["sys_ns"] - ti0["sys_ns"]) / dt_ns * 100.0
        total_pct = user_pct + sys_pct
        csw_hz = (ti1["csw"] - ti0["csw"]) / dt_s
        int_wk_hz = (ru1["int_wk"] - ru0["int_wk"]) / dt_s
        idle_wk_hz = (ru1["idle_wk"] - ru0["idle_wk"]) / dt_s

        label = os.path.basename(song) if song else "default"
        fd_tag = " force_display=1" if args.force_display else ""
        print(f"=== DAW Profile ({label}, {args.mode}{fd_tag}, {dt_s:.2f}s) ===")
        print(f"Total CPU: {total_pct:.4f}% (user: {user_pct:.4f}%, sys: {sys_pct:.4f}%)")
        print(f"Memory:    phys_footprint={ru1['footprint_mb']:.1f} MB, RSS={ti1['res_mb']:.1f} MB")
        print(f"Activity:  csw={csw_hz:.1f}/s, int_wkups={int_wk_hz:.1f}/s, pkg_idle_wkups={idle_wk_hz:.1f}/s")

        if os.path.exists(stats_path):
            print(f"Stats:     {open(stats_path).read().strip()}")

        print("--- Per-Thread CPU ---")
        rows = []
        for tid, info1 in th1.items():
            info0 = th0.get(tid, {"user_ns": 0, "sys_ns": 0})
            du = max(0, info1["user_ns"] - info0["user_ns"])
            ds = max(0, info1["sys_ns"] - info0["sys_ns"])
            up = du / dt_ns * 100.0
            sp = ds / dt_ns * 100.0
            rows.append((up + sp, up, sp, tid, info1["name"]))
        rows.sort(reverse=True)
        for tot, up, sp, tid, name in rows:
            if tot >= 0.005:
                print(f"  {tot:7.4f}% (u:{up:7.4f}% s:{sp:7.4f}%)  tid={tid:<8} {name}")

        if args.sample > 0:
            sample_out = os.path.join(tmpdir, "sample.txt")
            subprocess.run(
                ["sample", str(pid), str(args.sample), "-file", sample_out, "-mayDie"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            if os.path.exists(sample_out):
                print(f"--- sample ({sample_out}) ---")
                text = open(sample_out).read()
                idx = text.find("Call graph:")
                if idx != -1:
                    lines = text[idx:].splitlines()
                    print("\n".join(lines[:100]))
    finally:
        proc.send_signal(signal.SIGINT)
        try:
            proc.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
