"""Persistent Supertonic 3 TTS worker.

Protocol: one JSON object per line on stdin, one JSON reply per line on stdout.
Request:  {"text": "...", "out": "C:\\path\\file.wav", "lang": "ru"}
Reply:    {"ok": true, "path": "..."} or {"ok": false, "error": "..."}

Supertonic 3 is a ~99M-parameter ONNX model: CPU-only, ~400-550 MB RAM,
44.1 kHz output, 10 built-in voices and 31 languages including Russian.
The model is OpenRAIL-M; the runtime code is MIT.
"""

import json
import re
import sys
import traceback
import wave

import numpy as np
from supertonic import TTS

from tts_text import normalize_for_ru_silero

VOICE = sys.argv[1] if len(sys.argv) > 1 else "M1"
LANG = sys.argv[2] if len(sys.argv) > 2 else "ru"
SPEED = float(sys.argv[3]) if len(sys.argv) > 3 else 1.0
STEPS = int(sys.argv[4]) if len(sys.argv) > 4 else 8


def is_pure_latin(text: str) -> bool:
    has_latin = False
    for ch in text:
        if ch.isalpha():
            if ch.isascii():
                has_latin = True
            else:
                return False
    return has_latin


def reply(payload: dict) -> None:
    print(json.dumps(payload, ensure_ascii=False), flush=True)


def main() -> int:
    tts = TTS(auto_download=True)
    style = tts.get_voice_style(voice_name=VOICE)
    sample_rate = int(getattr(tts, "sample_rate", 44100))
    reply({"ready": True, "voice": VOICE, "sample_rate": sample_rate})

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
            raw_text = str(request.get("text", "")).strip()
            out = str(request["out"])
            if not raw_text:
                reply({"ok": False, "error": "empty text"})
                continue

            # Latin-only text goes through the native English branch. Mixed
            # RU/EN is transliterated by the shared normaliser, otherwise
            # Supertonic reads Latin names with the wrong stress.
            if is_pure_latin(raw_text):
                clean = re.sub(r"\s+", " ", raw_text).strip()
                lang = "en"
            else:
                clean = normalize_for_ru_silero(raw_text, stress=False)
                lang = str(request.get("lang") or LANG)

            if not clean or not any(ch.isalnum() for ch in clean):
                reply({"ok": True, "path": out, "skipped": True})
                continue

            wav, _duration = tts.synthesize(
                text=clean,
                voice_style=style,
                lang=lang,
                total_steps=STEPS,
                speed=SPEED,
            )
            samples = np.asarray(wav, dtype=np.float32).reshape(-1)
            pcm = (np.clip(samples, -1.0, 1.0) * 32767).astype(np.int16)
            # A short tail makes consecutive phrases sound less clipped.
            pcm = np.concatenate([pcm, np.zeros(int(sample_rate * 0.08), dtype=np.int16)])
            with wave.open(out, "wb") as handle:
                handle.setnchannels(1)
                handle.setsampwidth(2)
                handle.setframerate(sample_rate)
                handle.writeframes(pcm.tobytes())
            reply({"ok": True, "path": out, "sample_rate": sample_rate})
        except Exception as exc:  # noqa: BLE001
            reply({"ok": False, "error": f"{exc}\n{traceback.format_exc()[-800:]}"})

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
