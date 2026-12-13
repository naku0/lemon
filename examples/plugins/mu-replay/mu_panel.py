#!/usr/bin/env python3
"""Format LEMON DSP estimates for the Replay Mu panel."""
import json
import sys


def send(**message):
    print(json.dumps(message, ensure_ascii=False), flush=True)


def main():
    hello = json.loads(sys.stdin.readline())
    run_id = hello["run_id"]
    accepted = hello["version"] == 1
    send(type="ready", run_id=run_id, accepted=accepted,
         version=1 if accepted else None,
         reason_code=None if accepted else "unsupported_protocol_version")
    if not accepted:
        return
    for line in sys.stdin:
        frame = json.loads(line)
        if frame["run_id"] != run_id:
            continue
        if frame["type"] == "stop":
            return
        if frame["type"] == "features":
            metrics = frame["metrics"]
            first = metrics[0]
            band = f"{first['band']} [{first['low_hz']:g}-{first['high_hz']:g} Hz]"
            values = " · ".join(f"{m['channel_id'][:40]}: {m['value']:.1%}" for m in metrics)
            send(type="panel", run_id=run_id, source_frame_id=frame["frame_id"],
                 text=f"{band} · {values}"[:160])


if __name__ == "__main__":
    main()
