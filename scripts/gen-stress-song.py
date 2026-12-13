#!/usr/bin/env python3
"""Generate extreme multi-track DAW stress songs under /tmp/daw-mega-stress/."""

import json
import math
import os
import struct
import wave

OUT_DIR = "/tmp/daw-mega-stress"
WAV_PATH = os.path.join(OUT_DIR, "stem.wav")
PALETTE = [
    0xE8A85A, 0x6BB5D8, 0x7CC576, 0xD97B93,
    0xA78BFA, 0xE07A5F, 0x52B788, 0xD4B85A,
]


def ensure_stem_wav(path):
    sr = 48000
    duration = 8.0
    n = int(sr * duration)
    frames = bytearray()
    for i in range(n):
        t = i / sr
        env = math.exp(-(t % 0.5) * 8.0)
        s = env * (
            0.35 * math.sin(2.0 * math.pi * 110.0 * t)
            + 0.2 * math.sin(2.0 * math.pi * 220.0 * t)
            + 0.1 * math.sin(2.0 * math.pi * 330.0 * t)
        )
        l = max(-1.0, min(1.0, s))
        r = max(-1.0, min(1.0, s * 0.92))
        frames.extend(struct.pack("<hh", int(l * 32767), int(r * 32767)))
    with wave.open(path, "wb") as wf:
        wf.setnchannels(2)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(frames)


def generate_song(name, expanded_count=0):
    next_id = 2
    def alloc():
        nonlocal next_id
        v = next_id
        next_id += 1
        return v

    returns = []
    for i in range(6):
        rid = alloc()
        letter = chr(ord("A") + i)
        returns.append({
            "id": rid,
            "name": f"{letter} Return",
            "kind": "Return",
            "color": 0x7D8590,
            "volume": 0.85,
            "pan": 0.0,
            "muted": False,
            "soloed": False,
            "armed": False,
            "clips": [],
            "sends": [],
            "devices": [],
        })

    tracks = []
    selected_clip = None
    total_notes = 0
    total_clips = 0

    # 64 user tracks (32 Audio + 32 MIDI), 8 clips per track = 512 clips across 1,024 beats.
    # 50,000 total unique MIDI notes distributed across the 256 MIDI clips (~195-196 notes/clip)
    # with up to 32x loop repeats per clip (~500,000+ looped note instances).
    midi_clips_total = 32 * 8
    base_notes_per_clip = 50000 // midi_clips_total
    extra_notes = 50000 % midi_clips_total
    midi_clip_counter = 0

    for idx in range(64):
        tid = alloc()
        is_midi = (idx % 2 == 0)
        kind = "Midi" if is_midi else "Audio"
        color = PALETTE[idx % len(PALETTE)]
        sends = [
            {"return_id": r["id"], "amount": 0.15 if r_i == (idx % len(returns)) else 0.0}
            for r_i, r in enumerate(returns)
        ]

        clips = []
        for c_i in range(8):
            cid = alloc()
            start_beat = float(c_i * 128)
            loop_len = 4.0 if (c_i % 2 == 0) else 8.0
            length_beats = 128.0  # 16x or 32x loop repeats per clip

            if is_midi:
                n_count = base_notes_per_clip + (1 if midi_clip_counter < extra_notes else 0)
                midi_clip_counter += 1
                notes = []
                for n_i in range(n_count):
                    sb = (n_i / max(1, n_count)) * loop_len
                    pitch = 36 + ((n_i * 7 + idx) % 48)
                    notes.append({
                        "pitch": pitch,
                        "velocity": 90 + (n_i % 30),
                        "start_beat": round(sb, 6),
                        "duration_beats": 0.125,
                    })
                total_notes += len(notes)
                clip_kind = {"type": "midi", "notes": notes}
            else:
                clip_kind = {
                    "type": "audio",
                    "file_name": "stem.wav",
                    "source_path": WAV_PATH,
                    "offset_secs": 0.0,
                    "sample_rate": 48000,
                }

            clips.append({
                "id": cid,
                "name": f"T{idx + 1} C{c_i + 1}",
                "start_beat": start_beat,
                "length_beats": length_beats,
                "loop_length_beats": loop_len,
                "color": color,
                "kind": clip_kind,
            })
            total_clips += 1
            if selected_clip is None and is_midi:
                selected_clip = [tid, cid]

        # 1 active automation lane per track = 64 active lanes total.
        if idx % 2 == 0:
            auto = [{
                "target": {"Mixer": "Volume"},
                "param_name": "Track Volume",
                "kind": "Continuous",
                "default_value": 0.6666667,
                "points": [
                    {"beat": 0.0, "value": 0.55, "curve": 0.35},
                    {"beat": 256.0, "value": 0.85, "curve": -0.35},
                    {"beat": 512.0, "value": 0.45, "curve": 0.25},
                    {"beat": 1024.0, "value": 0.75, "curve": 0.0},
                ],
            }]
        else:
            auto = [{
                "target": {"Mixer": "Pan"},
                "param_name": "Track Panning",
                "kind": "Bipolar",
                "default_value": 0.5,
                "points": [
                    {"beat": 0.0, "value": 0.25, "curve": 0.2},
                    {"beat": 512.0, "value": 0.75, "curve": -0.2},
                    {"beat": 1024.0, "value": 0.5, "curve": 0.0},
                ],
            }]

        tracks.append({
            "id": tid,
            "name": f"{idx + 1} {'MIDI' if is_midi else 'Audio'}",
            "kind": kind,
            "color": color,
            "volume": 0.75,
            "pan": 0.0,
            "muted": False,
            "soloed": False,
            "armed": False,
            "clips": clips,
            "sends": sends,
            "devices": [],
            "automation": auto,
            "automation_expanded": idx < expanded_count,
        })

    project = {
        "format_version": 1,
        "name": name,
        "bpm": 124.0,
        "beats_per_bar": 4,
        "sample_rate": 48000,
        "next_id": next_id,
        "selected_track": tracks[0]["id"],
        "selected_clip": selected_clip,
        "tracks": tracks,
        "returns": returns,
        "master": {
            "id": 1,
            "name": "Master",
            "kind": "Master",
            "color": 0x4E545C,
            "volume": 1.0,
            "pan": 0.0,
            "muted": False,
            "soloed": False,
            "armed": False,
            "clips": [],
            "sends": [],
            "devices": [],
        },
    }
    return project, total_clips, total_notes


def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    ensure_stem_wav(WAV_PATH)

    for fname, name, exp in [
        ("MegaStress.daw", "MegaStress", 0),
        ("MegaStressExpanded.daw", "MegaStressExpanded", 16),
    ]:
        proj, clips, notes = generate_song(name, expanded_count=exp)
        out_path = os.path.join(OUT_DIR, fname)
        with open(out_path, "w") as f:
            json.dump(proj, f)
        print(
            f"Generated {out_path}: {os.path.getsize(out_path)/(1024*1024):.2f} MB, "
            f"tracks={len(proj['tracks'])}, returns={len(proj['returns'])}, "
            f"clips={clips}, notes={notes}, expanded={exp}"
        )


if __name__ == "__main__":
    main()
