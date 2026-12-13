#!/usr/bin/env python3
"""Exercise B2 through the same CLI used by analytical plugins v1."""
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BIN = Path(os.environ.get("LEMON_BIN", ROOT / "target/debug/lemon"))


def main():
    with tempfile.TemporaryDirectory(prefix="lemon-session-smoke-") as directory:
        root = Path(directory)
        home = root / "home"
        home.mkdir()
        env = dict(os.environ, HOME=str(home), XDG_DATA_HOME=str(home / "data"))

        def lemon(*args, error=None):
            result = subprocess.run([BIN, *args], env=env, capture_output=True, text=True, timeout=30)
            if error is None:
                assert result.returncode == 0, (result.stdout, result.stderr)
            else:
                assert result.returncode != 0 and error in result.stderr, result.stderr

        csv = root / "input.csv"
        with csv.open("w") as data:
            data.write("time,A0,A2\n")
            for i in range(1600):
                time = i / 250
                data.write(f"{time},{math.sin(time * 60)},{math.sin(time * 75)}\n")
        session = root / "session"
        lemon("import", csv, "--output", session, "--sample-rate", "250", "--time-column", "time")
        package = root / "package"
        shutil.copytree(ROOT / "examples/plugins/window-summary", package)
        original_manifest = json.loads((package / "plugin.json").read_text())
        config = package / "config.json"
        lemon("plugins", "add", package)

        def run(output, **kwargs):
            lemon("run", "plugin", "window-summary", "--input", session,
                  "--config", config, "--output", output, "--timeout", "2", **kwargs)

        successful = root / "successful"
        run(successful)
        expected = (successful / "summary.json").read_bytes()
        first = json.loads((successful / "run-manifest.json").read_text())
        assert first["counts"]["accepted"] > 0 and first["counts"]["rejected"] > 0
        assert first["source_sha256"]["raw.csv"] == hashlib.sha256((session / "raw.csv").read_bytes()).hexdigest()
        assert first["config_sha256"] == hashlib.sha256(config.read_bytes()).hexdigest()
        repeat = root / "repeat"
        run(repeat)
        assert expected == (repeat / "summary.json").read_bytes()
        repeated = json.loads((repeat / "run-manifest.json").read_text())
        assert first["run_id"] != repeated["run_id"]
        # The run ID is included in each frame. Counters and summary stay reproducible.
        run(successful, error="уже существует")
        for stream in ("raw", "filtered"):
            manifest = json.loads(json.dumps(original_manifest))
            manifest["capability"]["session_windows"]["streams"] = [stream]
            (package / "plugin.json").write_text(json.dumps(manifest))
            result = root / stream
            run(result)
            assert json.loads((result / "run-manifest.json").read_text())["input"]["streams"] == [stream]

        for field, value, error in [
            ("sample_rate_hz", 500, "500"),
            ("channel_ids", ["missing"], "missing"),
            ("markers_required", True, "маркеров"),
            ("format", "wrong", "session_windows_v1"),
        ]:
            manifest = json.loads(json.dumps(original_manifest))
            manifest["capability"]["session_windows"][field] = value
            (package / "plugin.json").write_text(json.dumps(manifest))
            failed = root / f"bad-{field}"
            run(failed, error=error)
            assert not failed.exists()

        (package / "plugin.json").write_text(json.dumps(original_manifest))
        executable = package / "window_summary.py"
        base = dict(schema_version=1, plugin=dict(id="window-summary", version="0.1.0"),
                    status="completed", artifacts=[], warnings=[])
        cases = [
            ("timeout", "import time; time.sleep(20)", "timed out"),
            ("crash", "raise SystemExit(7)", "status 7"),
            ("partial", "(out / 'plugin-result.json').write_text('{')", "plugin-result.json"),
            ("schema", "result['schema_version'] = 2; write_result()", "schema_version"),
            ("identity", "result['plugin']['version'] = 'wrong'; write_result()", "ID or version"),
            ("missing", "artifact('missing'); write_result()", "artifact"),
            ("escape", "artifact('../config.json'); write_result()", "invalid artifact path"),
            ("mutated", "(src / 'windows.ndjson').write_text(''); write_result()", "изменился"),
            ("failed", "result.update(status='failed', error='fixture refused'); write_result()", "fixture refused"),
            ("warnings", "result.update(status='completed_with_warnings'); write_result()", "requires warnings"),
        ]
        for name, body, error in cases:
            executable.write_text(
                "#!/usr/bin/env python3\nimport sys, json\nfrom pathlib import Path\n"
                "src, out = Path(sys.argv[2]), Path(sys.argv[6])\n"
                f"result = {base!r}\n"
                "def artifact(path): result['artifacts'].append(dict(path=path, kind='data', description='test'))\n"
                "def write_result(): (out / 'plugin-result.json').write_text(json.dumps(result))\n"
                + body + "\n"
            )
            output = root / name
            run(output, error=error)
            assert not output.exists()
            assert (successful / "summary.json").read_bytes() == expected
    print("PASS B2 session analysis, reproducibility, compatibility, validation, atomic output")


if __name__ == "__main__":
    main()
