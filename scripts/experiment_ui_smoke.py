#!/usr/bin/env python3
"""Hardware-free library → queue → preflight → recording integration check."""
import json
import csv
import os
from pathlib import Path
import pty
import select
import struct
import subprocess
import tempfile
import termios
import fcntl
import time

ROOT = Path(__file__).resolve().parents[1]


def dashboard_roundtrip(config_path, protocols, settings_path):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))
    env = {k: v for k, v in os.environ.items() if not k.startswith("LEMON_")}
    env["TERM"] = "xterm-256color"
    process = subprocess.Popen(
        [str(ROOT / "target/debug/lemon"), "run", "--config", str(config_path),
         "--settings", str(settings_path), "--protocols-dir", str(protocols)],
        stdin=slave, stdout=slave, stderr=slave, env=env)
    output = bytearray()

    def pump(seconds):
        until = time.monotonic() + seconds
        while time.monotonic() < until:
            if select.select([master], [], [], 0.05)[0]:
                output.extend(os.read(master, 65536))

    try:
        pump(0.5)
        for _ in range(4):
            os.write(master, b"\x1b[B")
            pump(0.15)
        os.write(master, b"\r")  # Demo form.
        pump(0.3)
        os.write(master, b"\r")  # Start Runtime and alternate dashboard.
        pump(1.2)
        os.write(master, b"\x1b")  # Stop dashboard and return to inline Home.
        pump(1.0)
        os.write(master, b"q")
        process.wait(timeout=6)
        assert process.returncode == 0, output.decode(errors="replace")[-5000:]
        assert b"\x1b[?1049h" in output, "dashboard did not enter alternate screen"
        assert b"\x1b[?1049l" in output, "dashboard did not leave alternate screen"
        assert b"Waveform" in output, "signal dashboard was not rendered"
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        os.close(master)
        os.close(slave)


def main():
    with tempfile.TemporaryDirectory(prefix="lemon-experiment-ui-") as tmp:
        root = Path(tmp)
        protocols = root / "protocols"
        protocols.mkdir()
        protocol = json.loads((ROOT / "experiments/right-hand.json").read_text())
        protocol["preparation_seconds"] = 0.1
        protocol["trials"][0].update(repetitions=1, baseline_seconds=0.2,
                                     cue_seconds=0.2, task_seconds=0.2, rest_seconds=0.2)
        (protocols / "test.json").write_text(json.dumps(protocol))
        config = json.loads((ROOT / "examples/synthetic.json").read_text())
        config["recording_dir"] = str(root / "recordings")
        config_path = root / "config.json"
        config_path.write_text(json.dumps(config))
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))
        env = {k: v for k, v in os.environ.items() if not k.startswith("LEMON_")}
        env["TERM"] = "xterm-256color"
        process = subprocess.Popen([str(ROOT / "target/debug/lemon"), "run",
            "--config", str(config_path), "--settings", str(root / "settings.json"),
            "--protocols-dir", str(protocols)], stdin=slave, stdout=slave, stderr=slave, env=env)
        output = bytearray()

        def pump(seconds):
            until = time.monotonic() + seconds
            while time.monotonic() < until:
                if select.select([master], [], [], 0.05)[0]:
                    output.extend(os.read(master, 65536))

        def send(keys, seconds=0.7):
            os.write(master, keys)
            pump(seconds)

        try:
            pump(0.5)
            send(b"\r")  # Main screen: conduct a new session.
            send(b"\r")  # Add the first task.
            send(b"\r")  # Add the same short task a second time.
            send(b"\t", 0.3)  # Focus the session program.
            send(b"\r", 0.8)  # Continue to saving.
            send(b"\r", 4.0)  # Verify output, then observe preflight.
            send(b"\r", 0.8)  # Accept readiness; recording opens.
            send(b"\r", 1.8)  # Start the first task.
            send(b"\r", 0.8)  # Continue to the second task.
            send(b"\r", 1.8)  # Start the second task.
            session_deadline = time.monotonic() + 6
            while time.monotonic() < session_deadline:
                manifests = list((root / "recordings").glob("*/session.json"))
                if manifests:
                    candidate = json.loads(manifests[0].read_text())
                    if candidate["ended_unix_ms"] is not None:
                        break
                pump(0.1)
            else:
                raise AssertionError("guided session did not reach Summary")
            send(b"\x1b")
            process.wait(timeout=8)
            assert process.returncode == 0, output.decode(errors="replace")[-5000:]
            sessions = list((root / "recordings").glob("*/session.json"))
            assert len(sessions) == 1
            session = json.loads(sessions[0].read_text())
            assert session["ended_unix_ms"] is not None
            assert len(session["experiments"]) == 2, session
            for item in session["experiments"]:
                assert item["status"] == "completed", item
                assert item["completed_trials"] == 1
                recording = sessions[0].parent / item["relative_path"]
                for name in ("raw.csv", "events.csv", "metadata.json", "experiment.json"):
                    assert (recording / name).is_file(), name
                sidecar = json.loads((recording / "experiment.json").read_text())
                assert sidecar["schema_version"] == 1  # Existing mu-erd contract.
                assert sidecar["status"] == "completed"
                assert any(e["kind"] == "TaskStart" for e in sidecar["events"])
                with (recording / "events.csv").open() as stream:
                    events = list(csv.DictReader(stream))
                assert sum(e["kind"] == "TrialEnd" for e in events) == 1, [e["kind"] for e in events]
                assert sum(e["kind"] == "TaskStart" for e in events) == 1
            print("PASS session wizard: four steps, two separate recordings and compatible sidecars")
            dashboard_roundtrip(config_path, protocols, root / "dashboard-settings.json")
            print("PASS Home inline → demo Dashboard alternate → Home inline")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    main()
