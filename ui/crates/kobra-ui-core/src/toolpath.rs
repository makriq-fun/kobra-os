//! Two streaming passes: measure projected bounds, then rasterize into a depth buffer.
use std::io::{self, BufRead, Seek};

pub const SIDE: usize = 112;
const N: usize = SIDE * 2;
type Point = [f32; 3];

fn project([x, y, z]: Point) -> Point {
    let along = 0.53 * x - 0.848 * y;
    [
        0.848 * x + 0.53 * y,
        0.45 * along - 0.893 * z,
        0.893 * along + 0.45 * z,
    ]
}

#[derive(Default)]
struct Machine {
    pos: [f32; 4],
    relative: bool,
    relative_e: bool,
    skip: bool,
    layer: bool,
    unsupported: bool,
}

impl Machine {
    fn line(&mut self, line: &str, emit: &mut impl FnMut(Point, Point)) {
        let line = line.trim();
        if let Some(comment) = line.strip_prefix(';') {
            let comment = comment.trim();
            if comment.starts_with("LAYER_CHANGE")
                || comment.starts_with("LAYER:")
                || comment.starts_with("CHANGE_LAYER")
            {
                self.layer = true;
                self.skip = false;
            }
            if let Some(kind) = comment
                .strip_prefix("TYPE:")
                .or_else(|| comment.strip_prefix("FEATURE:"))
            {
                let kind = kind.trim();
                self.skip = [
                    "Custom",
                    "Skirt",
                    "Brim",
                    "SKIRT",
                    "Prime tower",
                    "Wipe tower",
                ]
                .iter()
                .any(|k| kind.starts_with(k));
            }
            return;
        }
        let line = line.split(';').next().unwrap_or("").trim_end();
        let end = line.bytes().skip(1).take_while(u8::is_ascii_digit).count() + 1;
        let Some(cmd) = line.get(..end) else { return };
        match cmd {
            // Non-XY planes, absolute arc centres and inch units need a slicer preview.
            "G18" | "G19" | "G20" => self.unsupported = true,
            "G90" if line.starts_with("G90.1") => self.unsupported = true,
            "G90" => self.relative = false,
            "G91" => self.relative = true,
            "M82" => self.relative_e = false,
            "M83" => self.relative_e = true,
            "G0" | "G1" | "G00" | "G01" | "G92" | "G2" | "G3" | "G02" | "G03" => {
                let arc = matches!(cmd, "G2" | "G3" | "G02" | "G03");
                let mut center = [0.0; 2];
                let prev = self.pos;
                let mut rest = line[end..].trim_start();
                let mut extruding = false;
                while let Some(&key) = rest.as_bytes().first() {
                    let i = match key {
                        b'X' => 0,
                        b'Y' => 1,
                        b'Z' => 2,
                        b'E' => 3,
                        b'I' => 4,
                        b'J' => 5,
                        b'F' => 6,
                        b'R' if arc => {
                            self.unsupported = true;
                            return;
                        }
                        _ => break,
                    };
                    rest = &rest[1..];
                    let n = rest
                        .bytes()
                        .take_while(|b| matches!(b, b'0'..=b'9' | b'.' | b'-' | b'+'))
                        .count();
                    if i < 6 {
                        let Ok(v) = rest[..n].parse::<f32>() else {
                            return;
                        };
                        if i >= 4 {
                            center[i - 4] = v;
                            rest = rest[n..].trim_start();
                            continue;
                        }
                        let relative = if i == 3 {
                            self.relative_e
                        } else {
                            self.relative
                        };
                        self.pos[i] = if relative && cmd != "G92" {
                            prev[i] + v
                        } else {
                            v
                        };
                        if i == 3 {
                            extruding = if relative { v > 0.0 } else { v > prev[i] };
                        }
                    }
                    rest = rest[n..].trim_start();
                }
                if !self.skip
                    && cmd != "G92"
                    && extruding
                    && (arc || self.pos[..2] != prev[..2])
                    && prev[..3]
                        .iter()
                        .chain(&self.pos[..3])
                        .all(|v| v.abs() < 1000.)
                {
                    let start = [prev[0], prev[1], prev[2]];
                    let end = [self.pos[0], self.pos[1], self.pos[2]];
                    if arc {
                        arc_segments(start, end, center, cmd.ends_with('2'), emit);
                    } else {
                        emit(project(start), project(end));
                    }
                }
            }
            _ => {}
        }
    }
}

// G17 arcs use I/J offsets from the start. Limit chord error to about 0.05 mm.
fn arc_segments(
    start: Point,
    end: Point,
    [i, j]: [f32; 2],
    clockwise: bool,
    emit: &mut impl FnMut(Point, Point),
) {
    use std::f32::consts::TAU;
    let radius = i.hypot(j);
    if !(0.001..=10000.).contains(&radius) {
        return;
    }
    let (cx, cy) = (start[0] + i, start[1] + j);
    let angle = (-j).atan2(-i);
    let mut sweep = (end[1] - cy).atan2(end[0] - cx) - angle;
    if start[..2] == end[..2] {
        sweep = 0.;
    }
    if clockwise && sweep >= 0. {
        sweep -= TAU;
    }
    if !clockwise && sweep <= 0. {
        sweep += TAU;
    }
    let steps = (sweep.abs() * (radius / 0.4).sqrt().max(2.))
        .ceil()
        .clamp(1., 512.) as usize;
    let mut from = project(start);
    for n in 1..steps {
        let t = n as f32 / steps as f32;
        let (sin, cos) = (angle + sweep * t).sin_cos();
        let to = project([
            cx + radius * cos,
            cy + radius * sin,
            start[2] + (end[2] - start[2]) * t,
        ]);
        emit(from, to);
        from = to;
    }
    emit(from, project(end));
}

fn scan(input: &mut impl BufRead, mut emit: impl FnMut(Point, Point, bool)) -> io::Result<()> {
    let mut machine = Machine::default();
    let mut line = Vec::with_capacity(128);
    loop {
        line.clear();
        // Bound memory even for binary input or oversized slicer comments.
        if std::io::Read::take(&mut *input, 4096).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if line.len() == 4096 && !line.ends_with(b"\n") {
            input.skip_until(b'\n')?;
            continue;
        }
        if let Ok(s) = std::str::from_utf8(&line) {
            let layer = machine.layer;
            machine.line(s, &mut |a, b| emit(a, b, layer));
            if machine.unsupported {
                return Err(io::ErrorKind::Unsupported.into());
            }
        }
    }
    Ok(())
}

pub fn render(mut input: impl BufRead + Seek) -> Option<Vec<u8>> {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    let mut layered = false;
    scan(&mut input, |a, b, layer| {
        if layer && !layered {
            layered = true;
            min = [f32::INFINITY; 2];
            max = [f32::NEG_INFINITY; 2];
        }
        for i in 0..2 {
            min[i] = min[i].min(a[i]).min(b[i]);
            max[i] = max[i].max(a[i]).max(b[i]);
        }
    })
    .ok()?;
    let span = (max[0] - min[0]).max(max[1] - min[1]);
    if span < 0.01 {
        return None;
    }
    let scale = N as f32 * 0.84 / span;
    let offset = |i: usize| (N as f32 - (min[i] + max[i]) * scale) * 0.5;
    let mut depth = vec![f32::NEG_INFINITY; N * N];
    input.rewind().ok()?;
    scan(&mut input, |a, b, layer| {
        if layered && !layer {
            return;
        }
        let dx = (b[0] - a[0]) * scale;
        let dy = (b[1] - a[1]) * scale;
        let steps = dx.abs().max(dy.abs()).ceil().clamp(1., N as f32) as usize;
        let x = a[0] * scale + offset(0);
        let y = a[1] * scale + offset(1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let col = (x + dx * t) as usize;
            let row = (y + dy * t) as usize;
            if col >= N - 2 || row >= N - 2 {
                continue;
            }
            let z = (a[2] + (b[2] - a[2]) * t) * scale;
            let k = row * N + col;
            for j in [
                k,
                k + 1,
                k + 2,
                k + N,
                k + N + 1,
                k + N + 2,
                k + 2 * N,
                k + 2 * N + 1,
                k + 2 * N + 2,
            ] {
                depth[j] = depth[j].max(z);
            }
        }
    })
    .ok()?;

    // Estimate surface normals from nearby depths, then supersample the teal material.
    let mut pixels = vec![0; SIDE * SIDE * 4];
    for y in 0..SIDE {
        for x in 0..SIDE {
            let mut rgb = [0u16; 3];
            let mut coverage = 0;
            for k in [0, 1, N, N + 1].map(|d| 2 * (y * N + x) + d) {
                let z = depth[k];
                if !z.is_finite() || k < 2 * N || k >= N * N - 2 * N {
                    continue;
                }
                let delta = |d: usize| {
                    if depth[d] == f32::NEG_INFINITY {
                        -3.
                    } else {
                        (depth[d] - z).clamp(-6., 6.)
                    }
                };
                let dx = (delta(k + 2) - delta(k - 2)) * 0.25;
                let dy = (delta(k + 2 * N) - delta(k - 2 * N)) * 0.25;
                let light =
                    ((0.45 * dx + 0.75 * dy + 0.48) / (1. + dx * dx + dy * dy).sqrt()).max(0.);
                rgb[0] += (20. + 95. * light) as u16;
                rgb[1] += (91. + 151. * light) as u16;
                rgb[2] += (108. + 117. * light) as u16;
                coverage += 1;
            }
            if coverage > 0 {
                let p = 4 * (y * SIDE + x);
                for i in 0..3 {
                    pixels[p + i] = (rgb[i] / coverage) as u8;
                }
                pixels[p + 3] = (coverage * 255 / 4) as u8;
            }
        }
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn only_deposition_moves_contribute() {
        let input = "G90\nM82\nG0 X10 Y20 Z1\nG1 X12 E1\nG1 X15 E0\nG92 E0\nG1 X18 E2\nM83\nG91\nG1X2E0.4\nG1 E1\n";
        let mut lines = Vec::new();
        scan(&mut Cursor::new(input), |a, b, _| lines.push((a, b))).unwrap();
        let p = |x| project([x, 20., 1.]);
        assert_eq!(
            lines,
            vec![(p(10.), p(12.)), (p(15.), p(18.)), (p(18.), p(20.))]
        );
    }

    #[test]
    fn purge_and_skirt_do_not_affect_framing() {
        let model = ";LAYER_CHANGE\n;TYPE:External perimeter\nG0 X50 Y50\nG1 X65 E2\nG1 Y70 E3\n";
        let extra = format!("G1 X200 E1\n;LAYER:0\n;TYPE:SKIRT\nG1 Y200 E2\nG92 E0\n{model}");
        let pixels = render(Cursor::new(model)).unwrap();
        assert!(pixels.chunks_exact(4).any(|p| p[3] == 255));
        assert_eq!(pixels, render(Cursor::new(extra)).unwrap());
        assert_ne!(
            pixels,
            render(Cursor::new(model.replace("Y70", "Y52"))).unwrap()
        );
    }

    #[test]
    fn clockwise_and_counterclockwise_arcs_follow_opposite_semicircles() {
        for (cmd, y) in [("G2", 5.), ("G3", -5.)] {
            let code = format!("{cmd} X10 Y0 I5 J0 E1\n");
            let mut lines = Vec::new();
            scan(&mut Cursor::new(code), |a, b, _| lines.push((a, b))).unwrap();
            let top = project([5., y, 0.]);
            assert!(lines
                .iter()
                .any(|(_, b)| (b[0] - top[0]).abs() < 0.01 && (b[1] - top[1]).abs() < 0.01));
            assert_eq!(lines.last().unwrap().1, project([10., 0., 0.]));
        }
        assert!(render(Cursor::new("G3 I5 J0 E2")).is_some());
    }

    #[test]
    fn no_invented_geometry() {
        assert!(render(Cursor::new("G0 X5\nG1 E2\nG1 X7 E1\n")).is_none());
        assert!(render(Cursor::new(vec![255; 16000])).is_none());
        assert!(render(Cursor::new("G1 X12 E1\nG2 X20 R4 E2")).is_none());
    }
}
