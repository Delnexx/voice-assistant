import sys
import time

import numpy as np
import sounddevice as sd

needle = sys.argv[1] if len(sys.argv) > 1 else "your_microphone"
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 6.0

devices = [
    (i, d)
    for i, d in enumerate(sd.query_devices())
    if d["max_input_channels"] > 0 and needle.lower() in d["name"].lower()
]
if not devices:
    print(f"no input device matching '{needle}'")
    sys.exit(1)

index, device = devices[0]
print(f"device: [{index}] {device['name']}  sr={device['default_samplerate']}")
print("speak or play sound; level must move\n")

rate = 48000
block = 2400  # 50 ms

with sd.InputStream(device=index, channels=1, samplerate=rate, blocksize=block) as stream:
    end = time.time() + seconds
    while time.time() < end:
        data, overflowed = stream.read(block)
        peak = float(np.abs(data).max())
        rms = float(np.sqrt((data**2).mean()))
        bars = min(40, int(rms * 400))
        suffix = "  overflow" if overflowed else ""
        print(f"peak {peak:.4f}  rms {rms:.5f}  {'#' * bars}{suffix}")
