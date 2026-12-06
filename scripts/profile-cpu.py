#!/usr/bin/env python3
"""High-precision macOS CPU, per-thread, wakeup, and memory profiler for Sonomori.

Uses `proc_pidinfo` (PROC_PIDTASKINFO, PROC_PIDLISTTHREADS, PROC_PIDTHREADINFO)
and `proc_pid_rusage` (RUSAGE_INFO_V4) via libSystem for microsecond-accurate
user/system CPU%, per-thread attribution, interrupt wakeups/sec, and Activity
Monitor `phys_footprint` memory usage.
"""

import argparse
import ctypes
import math
import os
import signal
import struct
import subprocess
import sys
import tempfile
import time
import wave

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


def ensure_test_wav(path):
    if os.path.exists(path):
        return path
    sr = 44100
    duration = 8.0
    n = int(sr * duration)
    frames = bytearray()
    hit_len = sr // 2
    for i in range(n):
        hit_idx = i // hit_len
        t_hit = (i % hit_len) / sr
        env = math.exp(-t_hit * (6.0 + (hit_idx % 4) * 4.0))
        freq = 110.0 * (1.0 + (hit_idx % 5) * 0.5)
        click = math.exp(-t_hit * 200.0) * math.sin(2.0 * math.pi * 2400.0 * t_hit)
        s = env * (
            0.5 * math.sin(2.0 * math.pi * freq * t_hit)
            + 0.3 * math.sin(2.0 * math.pi * freq * 2.01 * t_hit)
            + 0.15 * math.sin(2.0 * math.pi * freq * 4.03 * t_hit)
        ) + 0.4 * click
        l = max(-1.0, min(1.0, s * 0.7))
        r = max(-1.0, min(1.0, s * 0.65))
        frames.extend(struct.pack("<hh", int(l * 32767), int(r * 32767)))
    with wave.open(path, "wb") as wf:
        wf.setnchannels(2)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(frames)
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", default="target/release/sonomori")
    parser.add_argument("--mode", choices=["playing", "stopped", "empty"], default="playing")
    parser.add_argument("--wav", default="/tmp/sonomori-bench.wav")
    parser.add_argument("--window", type=float, default=8.0)
    parser.add_argument("--settle", type=float, default=2.0)
    parser.add_argument("--sample", type=int, default=0, help="Run macOS `sample` for N seconds after window")
    parser.add_argument("--no-stats", action="store_true", help="Do not set SONOMORI_STATS (avoids 1Hz file write)")
    args = parser.parse_args()

    if args.mode != "empty":
        ensure_test_wav(args.wav)

    tmpdir = tempfile.mkdtemp(prefix="sonomori-prof-")
    ready_path = os.path.join(tmpdir, "ready")
    stats_path = os.path.join(tmpdir, "stats.txt")
    log_path = os.path.join(tmpdir, "app.log")

    env = os.environ.copy()
    if not args.no_stats:
        env["SONOMORI_STATS"] = stats_path
    else:
        env.pop("SONOMORI_STATS", None)
    if args.mode != "empty":
        env["SONOMORI_LOAD"] = args.wav
        env["SONOMORI_READY"] = ready_path
    if args.mode == "playing":
        env["SONOMORI_PLAY"] = "1"
    else:
        env.pop("SONOMORI_PLAY", None)

    prev_app = None
    try:
        prev_app = subprocess.check_output(
            ["osascript", "-e", 'tell application "System Events" to get name of first application process whose frontmost is true'],
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
    except Exception:
        prev_app = None

    log_file = open(log_path, "wb")
    proc = subprocess.Popen([args.bin], env=env, stdout=log_file, stderr=subprocess.STDOUT)
    pid = proc.pid

    def restore_focus():
        if prev_app:
            try:
                subprocess.run(
                    ["osascript", "-e", f'tell application "{prev_app}" to activate'],
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    timeout=1.0,
                )
            except Exception:
                pass

    try:
        if args.mode != "empty":
            deadline = time.monotonic() + 30.0
            restored = False
            while not os.path.exists(ready_path):
                if not restored:
                    time.sleep(0.3)
                    restore_focus()
                    restored = True
                if proc.poll() is not None:
                    log_file.close()
                    print(f"App exited early with {proc.returncode}", file=sys.stderr)
                    print(open(log_path).read(), file=sys.stderr)
                    return 1
                if time.monotonic() > deadline:
                    print("Timed out waiting for sample load", file=sys.stderr)
                    return 1
                time.sleep(0.1)
            restore_focus()
            status = open(ready_path).read().strip()
            if status != "ok":
                print(f"Sample load failed: {status}", file=sys.stderr)
                return 1
        else:
            time.sleep(0.4)
            restore_focus()
            time.sleep(1.1)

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

        print(f"=== Sonomori Profile ({args.mode}, {dt_s:.2f}s) ===")
        print(f"Total CPU: {total_pct:.4f}% (user: {user_pct:.4f}%, sys: {sys_pct:.4f}%)")
        print(f"Memory:    phys_footprint={ru1['footprint_mb']:.1f} MB, RSS={ti1['res_mb']:.1f} MB")
        print(f"Activity:  csw={csw_hz:.1f}/s, int_wkups={int_wk_hz:.1f}/s, pkg_idle_wkups={idle_wk_hz:.1f}/s")

        if os.path.exists(stats_path):
            print("--- SONOMORI_STATS ---")
            print(open(stats_path).read().strip())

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
            if tot >= 0.0005:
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
                    print("\n".join(lines[:120]))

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
