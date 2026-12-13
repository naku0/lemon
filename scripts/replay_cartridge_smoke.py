#!/usr/bin/env python3
"""Replay deterministic two-channel EEG through the registered Mu example in a PTY."""
import fcntl
import json
import math
import os
from pathlib import Path
import pty
import re
import shlex
import shutil
import signal
import struct
import subprocess
import tempfile
import termios

from smoke import BIN, ENV, ROOT, hold, screen_text, wait, wait_for

BIN = Path(os.environ.get("LEMON_BIN", BIN))


def scenario(root, env, recording, marker, from_home):
    settings = root / ("home.json" if from_home else "direct.json")
    if from_home:
        args = ["run", "--data-dir", str(recording), "--settings", str(settings)]
    else:
        args = ["run", "replay", str(recording), "--speed", "2", "--settings", str(settings)]
    previous_starts = marker.read_text().splitlines() if marker.exists() else []
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 42, 160, 0, 0))
    proc = subprocess.Popen([str(BIN), *args], stdin=slave, stdout=slave, stderr=slave, env=env)
    output = bytearray()

    def send(keys):
        os.write(master, keys)
        hold(master, output, 0.12)

    try:
        if from_home:
            wait_for(master, output, "Провести новую сессию")
            send(b"\x1b[B")
            send(b"\x1b[B")
            send(b"\r")
            wait_for(master, output, "[S] Воспроизвести эту папку")
            send(b"s")
        wait_for(master, output, "[6] Mu")
        assert (marker.read_text().splitlines() if marker.exists() else []) == previous_starts
        send(b"6")
        wait_for(master, output, "Модуль не запущен")
        send(b"k")
        wait_for(master, output, "Alpha/Mu [8-13 Hz]")
        wait_for(master, output, "C4:")
        screen = screen_text(output)
        for channel in ["C3", "C4"]:
            value = re.search(rf"{channel}: (\d+\.\d+)%", screen)
            assert value and float(value[1]) > 0, screen
        if from_home:
            active_pid = int(marker.read_text().splitlines()[-1])
            os.kill(active_pid, signal.SIGKILL)
            wait_for(master, output, "Данные не обновляются")
            assert "C3:" in screen_text(output)
        else:
            send(b"k")
            wait_for(master, output, "Модуль остановлен")
        send(b"k")
        if from_home:
            wait_for(master, output, "Модуль активен")
            send(b"\x1b")
            wait_for(master, output, "Провести новую сессию")
        else:
            wait_for(master, output, "Воспроизведение завершено", timeout=15)
            screen = screen_text(output)
            assert re.search(r"Alpha/Mu \[8-13 Hz\].*00:00:\d\d\.\d{3}", screen), screen
            assert "Ответ на финальный кадр не получен" not in screen, screen
        starts = marker.read_text().splitlines()
        assert len(starts) == len(previous_starts) + 2, starts
        for text in starts[-2:]:
            try:
                os.kill(int(text), 0)
            except ProcessLookupError:
                continue
            raise AssertionError(f"cartridge PID {text} still running")
        send(b"q")
        wait(proc, master, output)
        assert proc.returncode == 0, output.decode(errors="replace")[-2000:]
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(master)
        os.close(slave)


def no_estimates(root, env, recording, marker):
    start_count = len(marker.read_text().splitlines())
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 42, 160, 0, 0))
    proc = subprocess.Popen([str(BIN), "run", "replay", str(recording), "--speed", "0.5",
                             "--settings", str(root / "short.json")],
                            stdin=slave, stdout=slave, stderr=slave, env=env)
    output = bytearray()
    try:
        wait_for(master, output, "[6] Mu")
        os.write(master, b"6")
        wait_for(master, output, "Модуль не запущен")
        os.write(master, b"k")
        wait_for(master, output, "Воспроизведение завершено · результата нет")
        assert len(marker.read_text().splitlines()) == start_count + 1
        os.write(master, b"q")
        wait(proc, master, output)
        assert proc.returncode == 0
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(master)
        os.close(slave)


def main():
    with tempfile.TemporaryDirectory(prefix="lemon-replay-mu-") as directory:
        root = Path(directory)
        # Isolate the CLI fixture's platform registry from the interactive user's registry.
        sandbox_home = root / "fixture-user"
        sandbox_home.mkdir()
        env = dict(ENV, HOME=str(sandbox_home), XDG_DATA_HOME=str(sandbox_home / "data"),
                   XDG_CONFIG_HOME=str(sandbox_home / "config"), TERM="xterm-256color")
        marker = root / "started-pids"
        package = root / "module"
        shutil.copytree(ROOT / "examples/plugins/mu-replay", package)
        original = package / "mu_panel.py"
        manifest_path = package / "plugin.json"
        manifest = json.loads(manifest_path.read_text())
        manifest["entrypoint"]["program"] = "fixture"
        manifest_path.write_text(json.dumps(manifest))
        wrapper = package / "fixture"
        wrapper.write_text(f'#!/bin/sh\nprintf "%s\\n" "$$" >> {shlex.quote(str(marker))}\n'
                           f'exec python3 {shlex.quote(str(original))}\n')
        wrapper.chmod(0o700)
        subprocess.run([str(BIN), "plugins", "add", str(package)], env=env, check=True)
        assert not marker.exists()
        csv_path = root / "tones.csv"
        with csv_path.open("w") as stream:
            stream.write("time,C3,C4\n")
            for i in range(2500):
                t = i / 250
                stream.write(f"{t:.3f},{4 * math.sin(2 * math.pi * 10 * t):.8f},"
                             f"{2 * math.sin(2 * math.pi * 11 * t):.8f}\n")
        recording = root / "recording"
        subprocess.run([str(BIN), "import", str(csv_path), "--output", str(recording),
                        "--sample-rate", "250", "--units", "uV", "--time-column", "time"],
                       env=env, check=True)
        assert (recording / "raw.csv").exists()
        scenario(root, env, recording, marker, from_home=False)
        scenario(root, env, recording, marker, from_home=True)
        short_csv = root / "short.csv"
        short_csv.write_text("\n".join(csv_path.read_text().splitlines()[:251]) + "\n")
        short = root / "short-recording"
        subprocess.run([str(BIN), "import", str(short_csv), "--output", str(short),
                        "--sample-rate", "250", "--units", "uV", "--time-column", "time"],
                       env=env, check=True)
        no_estimates(root, env, short, marker)
        print("PASS Mu via CLI and Home: explicit start, DSP values, restart, EOF with and without estimates, exit cleanup")


if __name__ == "__main__":
    main()
