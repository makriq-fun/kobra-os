#!/usr/bin/env python3
"""Fit the X shaper from TEST_RESONANCES raw data with bounded memory."""

import argparse
from pathlib import Path
import sys

def resample_for_fit(data):
    import numpy as np

    duration = data[-1, 0] - data[0, 0]
    if not np.all(np.isfinite(data)) or duration <= 0:
        raise ValueError("Invalid accelerometer timestamps or samples")
    rate = (len(data) - 1) / duration
    step = max(1, int(rate // 350))
    if step == 1:
        return data

    # Remove frequencies above the post-decimation Nyquist limit before
    # reducing the sample rate. The X sweep measures up to 85 Hz.
    half_width = 63
    cutoff = min(150, 0.4 * rate / step) / rate
    offsets = np.arange(-half_width, half_width + 1)
    weights = np.sinc(2 * cutoff * offsets) * np.hamming(len(offsets))
    weights /= weights.sum()
    return np.column_stack(
        [data[half_width:-half_width:step, 0]]
        + [
            np.convolve(data[:, axis], weights, mode="valid")[::step]
            for axis in (1, 2, 3)
        ]
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sample", type=Path)
    parser.add_argument("--square-corner-velocity", type=float, default=8.0)
    args = parser.parse_args()
    meminfo = Path("/proc/meminfo")
    if meminfo.is_file():
        available = next(
            (int(line.split()[1]) for line in meminfo.read_text().splitlines()
             if line.startswith("MemAvailable:")),
            None,
        )
        if available is not None and available < 42 * 1024:
            parser.error("Fitting requires 42 MiB available RAM. Free memory and retry.")
    if args.sample.stat().st_size > 8 * 1024 * 1024:
        parser.error("Expected a raw X sweep CSV of at most 8 MiB")

    import numpy as np

    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "klipper/klippy"))
    from extras import shaper_calibrate

    samples = np.loadtxt(args.sample, delimiter=",", ndmin=2)
    if samples.shape[1] != 4 or len(samples) < 128:
        parser.error("Expected a raw Klipper CSV with time and three acceleration columns")

    helper = shaper_calibrate.ShaperCalibrate(printer=None)
    data = helper.process_accelerometer_data(str(args.sample), resample_for_fit(samples))
    data.normalize_to_frequencies()
    best, _ = helper.find_best_shaper(
        data, max_freq=120, scv=args.square_corner_velocity, logger=print
    )
    if best is None:
        parser.error("No shaper could be fitted to these samples")
    print(f"shaper_type_x: {best.name}\nshaper_freq_x: {best.freq:.1f}")


if __name__ == "__main__":
    main()
