#!/usr/bin/env python3
"""Fit an X or Y input shaper from TEST_RESONANCES raw data with bounded memory."""

import argparse
import json
import os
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

    # Remove frequencies above the post-decimation Nyquist limit while
    # retaining the full sweep up to the 135 Hz supported fit limit.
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
    parser.add_argument("--axis", choices=("x", "y"), default=None)
    parser.add_argument("--square-corner-velocity", type=float, default=8.0)
    parser.add_argument("--max-frequency", type=float, default=120.0,
                        help="upper frequency of the fitted spectrum, up to 135 Hz")
    parser.add_argument("--packed", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--decimated", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--json", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not 30.0 <= args.max_frequency <= 135.0:
        parser.error("--max-frequency must be between 30 and 135 Hz")
    if args.decimated:
        # If the board runs short of memory, sacrifice this disposable fit
        # process before Klipper or the services that manage the hardware.
        try:
            Path("/proc/self/oom_score_adj").write_text("500")
        except OSError:
            pass
        os.nice(10)
    axis = args.axis
    if axis is None:
        name_l = args.sample.name.lower()
        axis = "y" if ("_y_" in name_l or name_l.startswith("y-") or name_l.startswith("y_")) else "x"
    meminfo = Path("/proc/meminfo")
    if meminfo.is_file():
        available = next(
            (int(line.split()[1]) for line in meminfo.read_text().splitlines()
             if line.startswith("MemAvailable:")),
            None,
        )
        minimum = 26 if args.decimated else 24 if args.packed else 42
        if available is not None and available < minimum * 1024:
            parser.error(f"Fitting requires {minimum} MiB available RAM. Free memory and retry.")
    if args.sample.stat().st_size > 8 * 1024 * 1024:
        parser.error("Expected a raw sweep CSV of at most 8 MiB")

    import numpy as np

    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "klipper/klippy"))
    from extras import shaper_calibrate

    if args.packed:
        samples = np.memmap(args.sample, dtype=np.float64, mode="r").reshape(-1, 4)
    else:
        samples = np.loadtxt(args.sample, delimiter=",", ndmin=2)
    if samples.shape[1] != 4 or len(samples) < 128:
        parser.error("Expected a raw Klipper CSV with time and three acceleration columns")

    helper = shaper_calibrate.ShaperCalibrate(printer=None)
    spectrum = helper.process_accelerometer_data(str(args.sample), resample_for_fit(samples))
    measured = spectrum.freq_bins <= args.max_frequency
    frequencies = spectrum.freq_bins[measured]
    correction = 1.
    if args.decimated:
        rate = (len(samples) - 1) / (samples[-1, 0] - samples[0, 0])
        correction = (np.sinc(frequencies / (4. * rate))
                      / np.sinc(frequencies / rate)) ** 6
    data = shaper_calibrate.CalibrationData(
        spectrum.name, frequencies,
        *(spectrum.get_psd(axis)[measured] * correction for axis in ("all", "x", "y", "z")),
    )
    data.set_numpy(np)
    data.normalize_to_frequencies()
    best, _ = helper.find_best_shaper(
        data, max_freq=args.max_frequency, scv=args.square_corner_velocity,
        shaper_freqs=(None, None, 0.5) if args.decimated else None,
        logger=None if args.json else print,
    )
    if best is None:
        parser.error("No shaper could be fitted to these samples")
    if args.json:
        print(json.dumps({"type": best.name, "frequency": round(best.freq, 1),
                          "max_accel": round(best.max_accel)}))
    else:
        print(f"shaper_type_{axis}: {best.name}\nshaper_freq_{axis}: {best.freq:.1f}")


if __name__ == "__main__":
    main()
