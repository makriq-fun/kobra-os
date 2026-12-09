#!/usr/bin/env python3
"""Generate a small, conservative Klipper test print (20x20x3.2mm calibration tile).

Designed for first-print validation on Anycubic Kobra 2 Pro under unmodified
Klipper 28f60f7e + dsp_bridge:
  - Relative extrusion (M83), absolute XYZ (G90)
  - 0.40 mm nozzle, 0.20 mm layer height, 0.42 mm line width
  - Conservative speeds (20 mm/s first layer, 45 mm/s upper layers)
  - ~3.5-4.5 minutes total print time after heatup
"""

import argparse
import math
from pathlib import Path

FILAMENT_DIAMETER = 1.75
FILAMENT_AREA = math.pi * (FILAMENT_DIAMETER / 2.0) ** 2


def extrude_e(dx, dy, layer_h, line_w, flow=1.0):
    dist = math.hypot(dx, dy)
    vol = dist * layer_h * line_w * flow
    return vol / FILAMENT_AREA


def generate(
    out_path,
    hotend_temp=205,
    bed_temp=60,
    fan_speed=255,
    cx=110.0,
    cy=110.0,
    size=20.0,
    layers=16,
    layer_h=0.20,
    line_w=0.42,
    skip_home=False,
    calibrate_mesh=False,
):
    lines = []
    emit = lines.append

    emit("; Kobra 2 Pro Klipper v0.14.0 Calibration Tile")
    emit(f"; Size: {size:.1f}x{size:.1f}x{layers * layer_h:.2f} mm, center=({cx:.1f},{cy:.1f})")
    emit(f"; Temps: hotend={hotend_temp}C bed={bed_temp}C fan={fan_speed}/255")
    emit("G90 ; absolute XYZ")
    emit("M83 ; relative extrusion")
    emit("M106 S0 ; part fan off for first layer")
    emit(f"M140 S{bed_temp}")
    if calibrate_mesh:
        emit("M104 S150 ; non-oozing standby during mesh")
        emit("G28")
        emit(f"M190 S{bed_temp}")
        emit("BED_MESH_CALIBRATE")
        emit(f"M104 S{hotend_temp}")
    else:
        emit(f"M104 S{hotend_temp}")
        if not skip_home:
            emit("G28")
            emit("BED_MESH_PROFILE LOAD=default")
    emit("G1 Z10.0 F600")
    emit("G1 X10.0 Y20.0 F3600")
    emit(f"M190 S{bed_temp}")
    emit(f"M109 S{hotend_temp}")

    # Prime line along left edge X=10..10.6, Y=20..120
    emit("; Prime line")
    emit("G1 Z0.24 F600")
    emit("G1 X10.0 Y20.0 F3000")
    e_prime = extrude_e(0.0, 100.0, 0.24, 0.50, flow=1.1)
    emit(f"G1 X10.0 Y120.0 E{e_prime:.4f} F1200")
    emit("G1 X10.6 Y120.0 F3000")
    emit(f"G1 X10.6 Y20.0 E{e_prime:.4f} F1200")
    emit("G1 E-0.8 F1800 ; retract")
    emit("G1 Z2.0 F600")

    def move_rect(x0, y0, x1, y1, z, f_travel, f_print, lh, lw, flow=1.0, retract=True):
        emit(f"G1 X{x0:.3f} Y{y0:.3f} F{f_travel}")
        emit(f"G1 Z{z:.3f} F600")
        if retract:
            emit("G1 E0.8 F1800 ; unretract")
        pts = [(x1, y0), (x1, y1), (x0, y1), (x0, y0)]
        px, py = x0, y0
        for nx, ny in pts:
            e = extrude_e(nx - px, ny - py, lh, lw, flow)
            emit(f"G1 X{nx:.3f} Y{ny:.3f} E{e:.5f} F{f_print}")
            px, py = nx, ny
        if retract:
            emit("G1 E-0.8 F1800 ; retract")

    half = size / 2.0
    # 2-loop skirt on layer 0
    emit("; Skirt")
    for k in range(2):
        off = 4.0 + k * line_w
        move_rect(cx - half - off, cy - half - off, cx + half + off, cy + half + off,
                  layer_h, 4800, 1200, layer_h, line_w, flow=1.05, retract=True)

    for layer in range(layers):
        z = (layer + 1) * layer_h
        is_first = (layer == 0)
        f_perim = 1200 if is_first else 2400
        f_infill = 1200 if is_first else 2700
        flow = 1.05 if is_first else 1.0
        emit(f"; LAYER {layer} Z={z:.2f}")
        if layer == 1 and fan_speed > 0:
            emit(f"M106 S{fan_speed}")

        # 2 perimeters (outer then inner)
        for p_idx in range(2):
            inset = (0.5 + p_idx) * line_w
            move_rect(
                cx - half + inset, cy - half + inset,
                cx + half - inset, cy + half - inset,
                z, 4800, f_perim, layer_h, line_w, flow=flow, retract=True,
            )

        # Interior region
        in_x0 = cx - half + 2.2 * line_w
        in_x1 = cx + half - 2.2 * line_w
        in_y0 = cy - half + 2.2 * line_w
        in_y1 = cy + half - 2.2 * line_w

        solid = (layer < 3) or (layer >= layers - 3)
        spacing = line_w if solid else 2.0  # ~21% infill
        horiz = (layer % 2 == 0)

        if horiz:
            y = in_y0
            direction = 1
            first_seg = True
            while y <= in_y1 + 1e-4:
                sx, ex = (in_x0, in_x1) if direction > 0 else (in_x1, in_x0)
                if first_seg:
                    emit(f"G1 X{sx:.3f} Y{y:.3f} F4800")
                    emit(f"G1 Z{z:.3f} F600")
                    emit("G1 E0.8 F1800 ; unretract")
                    first_seg = False
                else:
                    e_step = extrude_e(0.0, spacing, layer_h, line_w, flow) if solid else 0.0
                    if e_step > 0:
                        emit(f"G1 X{sx:.3f} Y{y:.3f} E{e_step:.5f} F{f_infill}")
                    else:
                        emit(f"G1 X{sx:.3f} Y{y:.3f} F4800")
                e = extrude_e(ex - sx, 0.0, layer_h, line_w, flow)
                emit(f"G1 X{ex:.3f} Y{y:.3f} E{e:.5f} F{f_infill}")
                y += spacing
                direction *= -1
            emit("G1 E-0.8 F1800 ; retract")
        else:
            x = in_x0
            direction = 1
            first_seg = True
            while x <= in_x1 + 1e-4:
                sy, ey = (in_y0, in_y1) if direction > 0 else (in_y1, in_y0)
                if first_seg:
                    emit(f"G1 X{x:.3f} Y{sy:.3f} F4800")
                    emit(f"G1 Z{z:.3f} F600")
                    emit("G1 E0.8 F1800 ; unretract")
                    first_seg = False
                else:
                    e_step = extrude_e(spacing, 0.0, layer_h, line_w, flow) if solid else 0.0
                    if e_step > 0:
                        emit(f"G1 X{x:.3f} Y{sy:.3f} E{e_step:.5f} F{f_infill}")
                    else:
                        emit(f"G1 X{x:.3f} Y{sy:.3f} F4800")
                e = extrude_e(0.0, ey - sy, layer_h, line_w, flow)
                emit(f"G1 X{x:.3f} Y{ey:.3f} E{e:.5f} F{f_infill}")
                x += spacing
                direction *= -1
            emit("G1 E-0.8 F1800 ; retract")

    # Safe finish sequence
    emit("; Finish")
    emit("G1 E-1.5 F1800")
    emit("G91")
    emit("G1 Z15.0 F600")
    emit("G90")
    emit("G1 X10.0 Y200.0 F3600")
    emit("M104 S0")
    emit("M140 S0")
    emit("M106 S0")
    emit("M84")
    Path(out_path).write_text("\n".join(lines) + "\n")
    print(f"Wrote {len(lines)} lines to {out_path}")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("output")
    p.add_argument("--hotend", type=int, default=205)
    p.add_argument("--bed", type=int, default=60)
    p.add_argument("--fan", type=int, default=255)
    p.add_argument("--size", type=float, default=20.0)
    p.add_argument("--layers", type=int, default=16)
    p.add_argument("--skip-home", action="store_true")
    p.add_argument("--calibrate-mesh", action="store_true")
    args = p.parse_args()
    generate(
        args.output,
        hotend_temp=args.hotend,
        bed_temp=args.bed,
        fan_speed=args.fan,
        size=args.size,
        layers=args.layers,
        skip_home=args.skip_home,
        calibrate_mesh=args.calibrate_mesh,
    )


if __name__ == "__main__":
    main()
