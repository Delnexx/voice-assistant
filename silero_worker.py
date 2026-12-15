"""Persistent Silero v5 TTS worker.

Protocol: one JSON object per line on stdin, one JSON reply per line on stdout.
Request:  {"text": "...", "out": "C:\\path\\file.wav"}
Reply:    {"ok": true, "path": "..."} or {"ok": false, "error": "..."}

Silero v5_ru cannot read digits or Latin letters at all: apply_tts raises
ValueError on "7.42", "2026", "Sample Artist". Normalise everything to spoken
Russian before synthesis, and use a native English voice for fully English
sentences when that model is available.
"""

import json
import re
import sys
import traceback
import wave

import numpy as np
from silero import silero_tts

from tts_text import normalize_for_ru_silero

SPEAKER = sys.argv[1] if len(sys.argv) > 1 else "baya"
RATE = int(sys.argv[2]) if len(sys.argv) > 2 else 48000

_EN_MODEL = None
_EN_FAILED = False
_EN_SPEAKER = "en_0"


def _english_model():
    """Lazy-load the English voice; None means 'not available, transliterate'."""
    global _EN_MODEL, _EN_FAILED
    if _EN_MODEL is not None or _EN_FAILED:
        return _EN_MODEL
    try:
        _EN_MODEL, _ = silero_tts(language="en", speaker="v3_en")
    except Exception:
        _EN_FAILED = True
    return _EN_MODEL


def reply(payload: dict) -> None:
    print(json.dumps(payload, ensure_ascii=False), flush=True)


def main() -> int:
    model_ru, _ = silero_tts(language="ru", speaker="v5_ru")
    reply({"ready": True, "speaker": SPEAKER})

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

            has_cyr = bool(re.search(r"[А-Яа-яЁё]", raw_text))
            has_lat = bool(re.search(r"[A-Za-z]", raw_text))

            audio = None
            if has_lat and not has_cyr:
                model_en = _english_model()
                if model_en is not None:
                    try:
                        clean = re.sub(r"[^A-Za-z0-9\s.,!?;:'\-]", " ", raw_text)
                        clean = re.sub(r"\s+", " ", clean).strip()
                        audio = model_en.apply_tts(
                            text=clean, speaker=_EN_SPEAKER, sample_rate=RATE
                        )
                    except Exception:
                        audio = None

            if audio is None:
                clean_ru = normalize_for_ru_silero(raw_text)
                if not clean_ru or not any(ch.isalnum() for ch in clean_ru):
                    # Punctuation/emoji-only chunk: skip silently, not an error.
                    reply({"ok": True, "path": out, "skipped": True})
                    continue
                audio = model_ru.apply_tts(text=clean_ru, speaker=SPEAKER, sample_rate=RATE)

            samples = audio.detach().cpu().numpy() if hasattr(audio, "detach") else np.asarray(audio)
            pcm = (np.clip(samples, -1.0, 1.0) * 32767).astype(np.int16)
            # A short pause after every sentence makes the speech easier to follow.
            pcm = np.concatenate([pcm, np.zeros(int(RATE * 0.12), dtype=np.int16)])
            with wave.open(out, "wb") as handle:
                handle.setnchannels(1)
                handle.setsampwidth(2)
                handle.setframerate(RATE)
                handle.writeframes(pcm.tobytes())
            reply({"ok": True, "path": out})
        except Exception as exc:  # noqa: BLE001
            reply({"ok": False, "error": f"{exc}\n{traceback.format_exc()[-800:]}"})

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
