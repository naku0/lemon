#!/usr/bin/env python3
"""Summarize every candidate in a prepared LEMON session."""
import argparse
from collections import Counter
import json
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("input", "config", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    json.loads(args.config.read_text())
    manifest = json.loads((args.input / "manifest.json").read_text())
    if manifest["schema_version"] != 1:
        raise ValueError("unsupported session window schema")
    counts = {"accepted": 0, "rejected": 0}
    reasons = Counter()
    last = 0
    with (args.input / "windows.ndjson").open() as windows:
        for line in windows:
            window = json.loads(line)
            if window["run_id"] != manifest["run_id"] or window["frame_id"] != last + 1:
                raise ValueError("missing or foreign candidate")
            last = window["frame_id"]
            if window["type"] == "signal_window":
                counts["accepted"] += 1
            elif window["type"] == "window_rejected":
                counts["rejected"] += 1
                reasons.update({issue["reason"] for issue in window["issues"]})
            else:
                raise ValueError("unknown window type")
    if counts != manifest["counts"]:
        raise ValueError("incomplete window stream")
    (args.output / "summary.json").write_text(
        json.dumps({**counts, "reasons": dict(reasons)}, sort_keys=True) + "\n"
    )
    warnings = ["Some windows were rejected. See summary.json." ] if counts["rejected"] else []
    result = {
        "schema_version": 1,
        "plugin": {"id": "window-summary", "version": "0.1.0"},
        "status": "completed_with_warnings" if warnings else "completed",
        "artifacts": [{"path": "summary.json", "kind": "data", "description": "Window counts"}],
        "warnings": warnings,
    }
    temporary = args.output / "plugin-result.json.tmp"
    temporary.write_text(json.dumps(result) + "\n")
    temporary.replace(args.output / "plugin-result.json")


if __name__ == "__main__":
    main()
