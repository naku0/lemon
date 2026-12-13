#!/usr/bin/env python3
"""Check the shape of Replay windows and return a small diagnostic panel."""
import json
import math
import sys


def send(**message):
    print(json.dumps(message, ensure_ascii=False), flush=True)


def main():
    hello = json.loads(sys.stdin.readline())
    run_id = hello["run_id"]
    compatible = hello["version"] == 2
    send(type="ready", run_id=run_id, accepted=compatible,
         version=2 if compatible else None,
         reason_code=None if compatible else "unsupported_protocol_version")
    if not compatible:
        return
    assert set(hello) == {"type", "version", "run_id", "context", "input"}
    assert hello["context"] == "replay"
    source = hello["input"]
    assert set(source) == {"streams", "channel_ids", "units", "sample_rate_hz",
                           "window_samples", "hop_samples", "dsp_version", "windowing_version"}
    count = source["window_samples"]
    common = {"type", "run_id", "frame_id", "start_ns", "end_ns",
              "bridge_dropped_blocks", "plugin_dropped_frames"}
    for line in sys.stdin:
        frame = json.loads(line)
        assert frame["run_id"] == run_id
        if frame["type"] == "stop":
            return
        if frame["type"] == "window_rejected":
            assert set(frame) == common | {"issues"}
            text = "Окно отклонено: " + ", ".join(
                f"{item['channel_id']} {item['reason']}" for item in frame["issues"]
            )
        else:
            assert frame["type"] == "signal_window"
            assert set(frame) == common | {"segment_ids"} | set(source["streams"])
            assert len(frame["segment_ids"]) == len(source["channel_ids"])
            for stream in source["streams"]:
                assert len(frame[stream]) == len(source["channel_ids"])
                assert all(len(row) == count and all(map(math.isfinite, row)) for row in frame[stream])
            peaks = [
                f"{stream} {max(abs(value) for row in frame[stream] for value in row):.3g}"
                for stream in source["streams"]
            ]
            text = f"Окно {count} · " + "/".join(source["channel_ids"]) + " · " + ", ".join(peaks)
        send(type="panel", run_id=run_id, source_frame_id=frame["frame_id"], text=text[:160])


if __name__ == "__main__":
    main()
