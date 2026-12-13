#!/usr/bin/env python3
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def send(**fields):
    print(json.dumps(fields), flush=True)


mode = sys.argv[1]
Path("started").write_text(str(os.getpid()))
hello = json.loads(sys.stdin.readline())
assert set(hello) == {"type", "version", "run_id", "context"}
assert hello["type"] == "hello" and hello["context"] == "replay"
run_id = hello["run_id"]
if mode == "silent":
    time.sleep(20)
if mode == "partial":
    print('{"type":', end="", flush=True)
    sys.exit(0)
if mode == "long":
    os.write(1, b"x" * 17000)
    sys.exit(0)
if mode == "reject":
    send(type="ready", run_id=run_id, accepted=False, version=None,
         reason_code="unsupported_protocol_version")
    sys.exit(0)
if mode == "missing":
    send(type="ready", run_id=run_id, accepted=True, version=1)
    sys.exit(0)
if mode in {"blocked", "noisy"}:
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(20)"])
    Path("descendant").write_text(str(child.pid))
send(type="ready", run_id=run_id, accepted=True, version=1, reason_code=None)
if mode == "blocked":
    time.sleep(30)
if mode == "noisy":
    while True:
        os.write(2, b"x" * 8192)


def panel(frame, text, run=run_id):
    send(type="panel", run_id=run, source_frame_id=frame, text=text)


for line in sys.stdin:
    msg = json.loads(line)
    assert msg["run_id"] == run_id
    if msg["type"] == "stop":
        Path("stopped").touch()
        break
    frame = msg["frame_id"]
    assert set(msg) == {"type", "run_id", "frame_id", "signal_time_ns", "metrics",
                        "bridge_dropped_blocks", "plugin_dropped_frames"}
    assert msg["metrics"][0]["unit"] == "ratio"
    if mode == "order" and frame == 42:
        panel(41, "first")
        panel(42, "accepted")
        panel(41, "old")
        panel(999, "unknown")
        panel(42, "foreign", "00000000-0000-4000-8000-000000000000")
    elif mode == "late" and frame > 1:
        time.sleep(1)
        panel(frame, "late")
    elif mode == "no-answer" and frame > 1:
        pass
    elif mode == "control":
        panel(frame, "\x1b")
    elif mode == "order" and frame == 41:
        pass
    else:
        panel(frame, f"{msg['bridge_dropped_blocks']}/{msg['plugin_dropped_frames']}")
