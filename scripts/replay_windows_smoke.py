#!/usr/bin/env python3
"""Check an external IPC 2 cartridge through a real Replay Dashboard."""
import fcntl
import json
import math
import os
from pathlib import Path
import pty
import shutil
import struct
import subprocess
import tempfile
import termios

from smoke import BIN, ENV, ROOT, hold, screen_text, wait, wait_for

BIN = Path(os.environ.get("LEMON_BIN", BIN))


def main():
    with tempfile.TemporaryDirectory(prefix="lemon-window-smoke-") as directory:
        root = Path(directory)
        home = root / "home"
        home.mkdir()
        env = dict(ENV, HOME=str(home), XDG_DATA_HOME=str(home / "data"),
                   XDG_CONFIG_HOME=str(home / "config"), TERM="xterm-256color")
        package = root / "package"
        shutil.copytree(ROOT / "examples/plugins/replay-windows", package)
        subprocess.run([BIN, "plugins", "add", package], env=env, check=True)
        csv = root / "input.csv"
        with csv.open("w") as stream:
            stream.write("time,A0,A2\n")
            for sample in range(1650):
                t = sample / 250
                stream.write(f"{t:.3f},{4 * math.sin(math.tau * 10 * t):.8f},"
                             f"{3 * math.sin(math.tau * 11 * t):.8f}\n")
        recording = root / "recording"
        subprocess.run([BIN, "import", csv, "--output", recording, "--sample-rate", "250",
                        "--units", "uV", "--time-column", "time"], env=env, check=True)
        override = root / "config.json"
        override.write_text(json.dumps({"processing": {"window_samples": 128, "hop_samples": 32}}))
        for speed in (1, 2):
            master, slave = pty.openpty()
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 42, 160, 0, 0))
            proc = subprocess.Popen([BIN, "run", "replay", recording, "--speed", str(speed),
                                     "--config", override, "--settings", root / "settings.json"],
                                    stdin=slave, stdout=slave, stderr=slave, env=env)
            output = bytearray()
            try:
                wait_for(master, output, "[6] Mu")
                os.write(master, b"6")
                wait_for(master, output, "[W] Окна Raw/Filtered")
                os.write(master, b"w")
                wait_for(master, output, "Окна Replay · IPC 2")
                wait_for(master, output, "Окно 500")
                text = screen_text(output)
                assert all(value in text for value in ("A0/A2", "raw ", "filtered ")), text
                wait_for(master, output, "Воспроизведение завершено")
                text = screen_text(output)
                assert "Окно отклонено:" in text and "InsufficientData" in text, text
                assert "Финальный кадр не доставлен" not in text, text
                assert "00:00:06.796" in text and "мост: 0" in text, text
                os.write(master, b"q")
                hold(master, output, 0.1)
                wait(proc, master, output)
                assert proc.returncode == 0
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                os.close(master)
                os.close(slave)
    print("PASS IPC 2 Replay: external cartridge, recorded window settings, matrices, EOF tail")


if __name__ == "__main__":
    main()
