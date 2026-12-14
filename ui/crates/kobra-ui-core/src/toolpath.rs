//! G-code toolpath previews in two streaming passes.
//!
//! Pass 1 parses every extrusion, notes the filament colour the slicer wrote and
//! bins extruded length into 4 mm cells of the bed. The largest connected group of
//! cells printed above the first layers is the model; purge lines, priming blobs
//! and skirts are dropped, including unlabelled ones from our own calibration
//! files. Pass 2 rasterizes the model into a depth buffer at twice the output
//! resolution and shades it in the Atelier palette with a soft outline, a cavity
//! term and a contact shadow, so every file looks like part of the interface on
//! the 124 PPI panel. The filament colour is reported separately for the UI.
//!
//! Peak memory for the 150 px preview: depth and shadow buffers 2 × 352 KiB, two
//! framing grids 2 × 320 KiB and a 128 KiB footprint, about 1.5 MiB while it runs.
use std::io::{self, BufRead, Seek};

/// Side of list and home thumbnails in pixels (shown at 52-66 px).
pub const SIDE: usize = 80;
/// Side of the preview on the file details page, drawn 1:1.
pub const LARGE_SIDE: usize = 150;

type Point = [f32; 3];

fn project([x, y, z]: Point) -> Point {
    let along = 0.53 * x - 0.848 * y;
    [
        0.848 * x + 0.53 * y,
        0.45 * along - 0.893 * z,
        0.893 * along + 0.45 * z,
    ]
}

// Bed cells for framing: 4 mm over -64..448 mm covers any sane machine.
const CELL_MM: f32 = 4.0;
const CELL_ORIGIN: f32 = -64.0;
const CELLS: usize = 128;

fn cell_of(p: Point) -> Option<usize> {
    let cx = ((p[0] - CELL_ORIGIN) / CELL_MM).floor();
    let cy = ((p[1] - CELL_ORIGIN) / CELL_MM).floor();
    if !(0.0..CELLS as f32).contains(&cx) || !(0.0..CELLS as f32).contains(&cy) {
        return None;
    }
    Some(cy as usize * CELLS + cx as usize)
}

#[derive(Default)]
struct Machine {
    pos: [f32; 4],
    relative: bool,
    relative_e: bool,
    skip: bool,
    layer: bool,
    unsupported: bool,
    filament: Filament,
    /// The slicer labels features, so skirts and purges are already skipped.
    typed: bool,
}

/// What the slicer recorded about the filament, for the file list and details.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filament {
    pub colour: Option<[u8; 3]>,
    pub material: Option<String>,
}

pub(crate) fn parse_colour(value: &str) -> Option<[u8; 3]> {
    // Multi-extruder slicers write "#AABBCC;#DDEEFF"; the first tool prints the model.
    let hex = value.trim().trim_matches('"').split([';', ',']).next()?.trim();
    let hex = hex.strip_prefix('#')?;
    if hex.len() < 6 {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// Material name from "; filament_type = PETG;PLA": the first tool, at most 10
/// printable characters, so a broken header cannot flood the chip.
pub(crate) fn parse_material(value: &str) -> Option<String> {
    let name = value.trim().trim_matches('"').split([';', ',']).next()?.trim();
    let ok = !name.is_empty() && name.len() <= 10 && name.chars().all(|c| c.is_ascii_alphanumeric() || "+-_ ".contains(c));
    ok.then(|| name.to_string())
}

impl Machine {
    fn comment(&mut self, comment: &str) {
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
            self.typed = true;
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
        // PrusaSlicer, OrcaSlicer and Bambu Studio: "; filament_colour = #F2754E"
        // and "; filament_type = PETG", usually in the config block at the end.
        if let Some((key, value)) = comment.split_once('=') {
            let key = key.trim();
            let filament = &mut self.filament;
            if filament.colour.is_none()
                && matches!(key, "filament_colour" | "filament_color" | "extruder_colour")
            {
                filament.colour = parse_colour(value);
            }
            if filament.material.is_none() && key == "filament_type" {
                filament.material = parse_material(value);
            }
        }
    }

    fn line(&mut self, line: &str, emit: &mut impl FnMut(Point, Point)) {
        let line = line.trim();
        if let Some(comment) = line.strip_prefix(';') {
            self.comment(comment);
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
                        emit(start, end);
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
    let mut from = start;
    for n in 1..steps {
        let t = n as f32 / steps as f32;
        let (sin, cos) = (angle + sweep * t).sin_cos();
        let to = [
            cx + radius * cos,
            cy + radius * sin,
            start[2] + (end[2] - start[2]) * t,
        ];
        emit(from, to);
        from = to;
    }
    emit(from, end);
}

/// Cuts long moves into pieces no longer than a framing cell. Framing and the
/// model mask look at piece midpoints, so a 20 mm wall from one G1 must still
/// touch every cell it crosses.
fn split(a: Point, b: Point, emit: &mut impl FnMut(Point, Point)) {
    let pieces = ((b[0] - a[0]).hypot(b[1] - a[1]) / CELL_MM).ceil().clamp(1., 1024.) as usize;
    let mut from = a;
    for i in 1..pieces {
        let t = i as f32 / pieces as f32;
        let to = [0, 1, 2].map(|j| a[j] + (b[j] - a[j]) * t);
        emit(from, to);
        from = to;
    }
    emit(from, b);
}

/// Streams extrusion segments in machine coordinates. Returns what the slicer
/// recorded about the filament and whether features were labelled.
fn scan(
    input: &mut impl BufRead,
    mut emit: impl FnMut(Point, Point, bool),
) -> io::Result<(Filament, bool)> {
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
            machine.line(s, &mut |a, b| split(a, b, &mut |a, b| emit(a, b, layer)));
            if machine.unsupported {
                return Err(io::ErrorKind::Unsupported.into());
            }
        }
    }
    Ok((machine.filament, machine.typed))
}

/// Per-cell extruded length and projected bounds, gathered in pass 1.
struct Framing {
    length: Vec<f32>,
    bounds: Vec<[f32; 4]>,
}

impl Framing {
    fn new() -> Self {
        Self {
            length: vec![0.0; CELLS * CELLS],
            bounds: vec![[f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY]; CELLS * CELLS],
        }
    }

    fn add(&mut self, a: Point, b: Point) {
        let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, 0.0];
        let Some(c) = cell_of(mid) else { return };
        self.length[c] += (b[0] - a[0]).hypot(b[1] - a[1]).max(0.05);
        let (pa, pb) = (project(a), project(b));
        let bound = &mut self.bounds[c];
        bound[0] = bound[0].min(pa[0]).min(pb[0]);
        bound[1] = bound[1].max(pa[0]).max(pb[0]);
        bound[2] = bound[2].min(pa[1]).min(pb[1]);
        bound[3] = bound[3].max(pa[1]).max(pb[1]);
    }

    /// Keeps the connected group of occupied cells (gaps up to one cell bridged)
    /// that holds the most filament.
    fn model_mask(&self) -> Vec<bool> {
        let mut group = vec![u32::MAX; CELLS * CELLS];
        let mut best = (0.0f32, u32::MAX);
        let mut stack = Vec::new();
        for start in 0..CELLS * CELLS {
            if self.length[start] <= 0.0 || group[start] != u32::MAX {
                continue;
            }
            let id = start as u32;
            let mut total = 0.0;
            group[start] = id;
            stack.push(start);
            while let Some(c) = stack.pop() {
                total += self.length[c];
                let (x, y) = ((c % CELLS) as isize, (c / CELLS) as isize);
                for dy in -2..=2isize {
                    for dx in -2..=2isize {
                        let (nx, ny) = (x + dx, y + dy);
                        if nx < 0 || ny < 0 || nx >= CELLS as isize || ny >= CELLS as isize {
                            continue;
                        }
                        let n = ny as usize * CELLS + nx as usize;
                        if self.length[n] > 0.0 && group[n] == u32::MAX {
                            group[n] = id;
                            stack.push(n);
                        }
                    }
                }
            }
            if total > best.0 {
                best = (total, id);
            }
        }
        group.iter().map(|&g| g == best.1).collect()
    }
}

/// Height above the lowest extrusion that still counts as the first layers.
/// Skirts, purge lines and priming blobs never rise above it.
const BASE_MM: f32 = 0.3;
/// Footprint grid step; skirts sit 2 mm or more from the model.
const FOOT_MM: f32 = 0.5;
const FOOT: usize = (CELLS as f32 * CELL_MM / FOOT_MM) as usize;

/// 0.5 mm occupancy of everything printed above the first layers (128 KiB).
struct Footprint(Vec<u64>);

impl Footprint {
    fn index(x: f32, y: f32) -> Option<usize> {
        let (x, y) = (((x - CELL_ORIGIN) / FOOT_MM).floor(), ((y - CELL_ORIGIN) / FOOT_MM).floor());
        if !(0.0..FOOT as f32).contains(&x) || !(0.0..FOOT as f32).contains(&y) {
            return None;
        }
        Some(y as usize * FOOT + x as usize)
    }

    fn mark(&mut self, a: Point, b: Point) {
        let steps = ((b[0] - a[0]).hypot(b[1] - a[1]) / FOOT_MM).ceil().clamp(1., 8192.) as usize;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            if let Some(k) = Self::index(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t) {
                self.0[k / 64] |= 1 << (k % 64);
            }
        }
    }

    /// True when the point lies within about 1 mm of something printed above the base.
    fn near(&self, x: f32, y: f32) -> bool {
        (-1..=1).any(|dy| {
            (-1..=1).any(|dx| {
                Self::index(x + dx as f32 * FOOT_MM, y + dy as f32 * FOOT_MM).is_some_and(|k| self.0[k / 64] & (1 << (k % 64)) != 0)
            })
        })
    }
}

/// Renders a `side`×`side` RGBA preview, or `None` when the file has no usable
/// extrusion moves (then the caller falls back to the slicer's own thumbnail).
pub fn render(mut input: impl BufRead + Seek, side: usize) -> Option<Render> {
    let n = side * 2;
    let mut all = Framing::new();
    let mut upper = Framing::new();
    let mut footprint = Footprint(vec![0; FOOT * FOOT / 64]);
    let mut lowest = f32::INFINITY;
    let mut layered = false;
    let (filament, typed) = scan(&mut input, |a, b, layer| {
        // Once layer markers appear, moves before the first one are start G-code.
        if layer && !layered {
            layered = true;
            (all, upper, lowest) = (Framing::new(), Framing::new(), f32::INFINITY);
            footprint.0.fill(0);
        }
        if layered && !layer {
            return;
        }
        let z = a[2].max(b[2]);
        lowest = lowest.min(z);
        all.add(a, b);
        // `lowest` only falls, so anything marked here stays above the base.
        if z > lowest + BASE_MM {
            upper.add(a, b);
            footprint.mark(a, b);
        }
    })
    .ok()?;
    // A model taller than its first layers frames itself; flat files keep everything.
    let tall = upper.length.iter().any(|&l| l > 0.0);
    // Unlabelled files (our calibration G-code) need the footprint test for skirts.
    // Labelled ones keep thin flanges that belong to the model.
    let unlabelled_tall = tall && !typed;
    let framing = if unlabelled_tall { upper } else { all };
    let mask = framing.model_mask();
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for (c, bound) in framing.bounds.iter().enumerate() {
        if mask[c] {
            min = [min[0].min(bound[0]), min[1].min(bound[2])];
            max = [max[0].max(bound[1]), max[1].max(bound[3])];
        }
    }
    drop(framing);
    let span = (max[0] - min[0]).max(max[1] - min[1]);
    if !(span >= 0.01) {
        return None;
    }
    let scale = n as f32 * 0.86 / span;
    let offset = |i: usize| (n as f32 - (min[i] + max[i]) * scale) * 0.5;
    let (ox, oy) = (offset(0), offset(1));
    let mut depth = vec![f32::NEG_INFINITY; n * n];
    let mut ground = vec![0.0; n * n];
    input.rewind().ok()?;
    let mut seen_layer = false;
    scan(&mut input, |a, b, layer| {
        seen_layer |= layer;
        if seen_layer && !layer {
            return;
        }
        let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, 0.0];
        if !cell_of(mid).is_some_and(|c| mask[c]) {
            return;
        }
        // First-layer lines outside the model's footprint are a skirt or purge.
        if unlabelled_tall && a[2].max(b[2]) <= lowest + BASE_MM && !footprint.near(mid[0], mid[1]) {
            return;
        }
        // Where the model touches the plate, its ground outline feeds the contact shadow.
        let on_plate = a[2].max(b[2]) <= lowest + BASE_MM;
        let (ga, gb) = (project([a[0], a[1], lowest]), project([b[0], b[1], lowest]));
        let (a, b) = (project(a), project(b));
        let dx = (b[0] - a[0]) * scale;
        let dy = (b[1] - a[1]) * scale;
        let steps = dx.abs().max(dy.abs()).ceil().clamp(1., n as f32) as usize;
        let x = a[0] * scale + ox;
        let y = a[1] * scale + oy;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let px = x + dx * t;
            let py = y + dy * t;
            if px < 0.0 || py < 0.0 {
                continue;
            }
            let (col, row) = (px as usize, py as usize);
            if col >= n - 2 || row >= n - 2 {
                continue;
            }
            let z = (a[2] + (b[2] - a[2]) * t) * scale;
            let k = row * n + col;
            for j in [k, k + 1, k + 2, k + n, k + n + 1, k + n + 2, k + 2 * n, k + 2 * n + 1, k + 2 * n + 2] {
                depth[j] = depth[j].max(z);
            }
        }
        if on_plate {
            let (dx, dy) = ((gb[0] - ga[0]) * scale, (gb[1] - ga[1]) * scale);
            let steps = dx.abs().max(dy.abs()).ceil().clamp(1., n as f32) as usize;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let px = ga[0] * scale + ox + dx * t;
                let py = ga[1] * scale + oy + dy * t;
                if px >= 0.0 && py >= 0.0 && (px as usize) < n && (py as usize) < n {
                    ground[py as usize * n + px as usize] = 1.0;
                }
            }
        }
    })
    .ok()?;
    Some(Render { rgba: shade(&depth, ground, n, side), filament })
}

/// A rendered preview and what the slicer recorded about the filament.
#[derive(Debug, PartialEq)]
pub struct Render {
    pub rgba: Vec<u8>,
    pub filament: Filament,
}

/// Atelier palette from `theme.slint`: shadowed walls are olive graphite, still
/// well above the #0C0F13..#262D36 backgrounds so no face melts into the UI; lit
/// faces reach `accent` (#C9F04A) and the brightest tops turn pale.
const RAMP: [(f32, [f32; 3]); 5] = [
    (0.0, [0x2B as f32, 0x34 as f32, 0x1D as f32]),
    (0.4, [0x4E as f32, 0x63 as f32, 0x22 as f32]),
    (0.7, [0x88 as f32, 0xAA as f32, 0x2B as f32]),
    (0.95, [0xC9 as f32, 0xF0 as f32, 0x4A as f32]),
    (1.25, [0xF0 as f32, 0xFF as f32, 0xC4 as f32]),
];

/// Maps a brightness to the theme ramp, in 0..255 sRGB.
pub(crate) fn ramp(level: f32) -> [f32; 3] {
    let level = level.clamp(0.0, RAMP[RAMP.len() - 1].0);
    let i = RAMP.iter().rposition(|(l, _)| *l <= level).unwrap_or(0).min(RAMP.len() - 2);
    let ((l0, c0), (l1, c1)) = (RAMP[i], RAMP[i + 1]);
    let t = (level - l0) / (l1 - l0);
    [0, 1, 2].map(|j| c0[j] + (c1[j] - c0[j]) * t)
}

/// Two box blurs approximate a Gaussian for the soft contact shadow.
fn blur(field: &mut [f32], n: usize, radius: usize) {
    let mut line = vec![0.0; n];
    for _ in 0..2 {
        for (stride, step) in [(n, 1), (1, n)] {
            for start in (0..n).map(|i| i * stride) {
                let mut sum = 0.0;
                for i in 0..n + radius {
                    if i < n {
                        sum += field[start + i * step];
                    }
                    if i >= 2 * radius + 1 && i - 2 * radius - 1 < n {
                        sum -= field[start + (i - 2 * radius - 1) * step];
                    }
                    if i >= radius {
                        line[i - radius] = sum / (2 * radius + 1) as f32;
                    }
                }
                for i in 0..n {
                    field[start + i * step] = line[i];
                }
            }
        }
    }
}

fn shade(depth: &[f32], mut ground: Vec<f32>, n: usize, side: usize) -> Vec<u8> {
    let radius = (n / 40).max(2);
    blur(&mut ground, n, radius);
    let mut pixels = vec![0; side * side * 4];
    let at = |k: isize| -> f32 {
        if k < 0 || k as usize >= depth.len() {
            f32::NEG_INFINITY
        } else {
            depth[k as usize]
        }
    };
    let ni = n as isize;
    for y in 0..side {
        for x in 0..side {
            let mut rgb = [0f32; 3];
            let mut alpha = 0f32;
            for k in [0, 1, n, n + 1].map(|d| 2 * (y * n + x) + d) {
                let z = depth[k];
                if !z.is_finite() {
                    // The shadow falls slightly below the base, under a light from above.
                    let lift = k as isize - (radius as isize / 2) * ni;
                    let shadow = if lift >= 0 { ground[lift as usize] } else { 0.0 };
                    alpha += (shadow * 1.6).min(1.0) * 0.5;
                    continue;
                }
                let k = k as isize;
                let delta = |d: isize| {
                    let v = at(k + d);
                    if v == f32::NEG_INFINITY { -3. } else { (v - z).clamp(-6., 6.) }
                };
                let dx = (delta(2) - delta(-2)) * 0.25;
                let dy = (delta(2 * ni) - delta(-2 * ni)) * 0.25;
                let light = ((0.45 * dx + 0.75 * dy + 0.48) / (1. + dx * dx + dy * dy).sqrt()).max(0.);
                // Silhouette: an empty pixel nearby darkens the rim.
                let edge = [3, -3, 3 * ni, -3 * ni].iter().any(|&d| at(k + d) == f32::NEG_INFINITY);
                // Cavity: pixels below their surroundings get less light.
                let around = [4, -4, 4 * ni, -4 * ni]
                    .iter()
                    .map(|&d| at(k + d))
                    .filter(|v| v.is_finite())
                    .fold((0.0, 0), |(s, c), v| (s + v, c + 1));
                let cavity = if around.1 > 0 {
                    ((around.0 / around.1 as f32 - z) * 0.08).clamp(0.0, 0.35)
                } else {
                    0.0
                };
                let mut level = (0.2 + 1.0 * light) * (1.0 - cavity);
                if edge {
                    level *= 0.7;
                }
                let c = ramp(level);
                for i in 0..3 {
                    rgb[i] += c[i];
                }
                alpha += 1.0;
            }
            if alpha > 0.0 {
                let p = 4 * (y * side + x);
                // Shadow samples add coverage but no colour, so they read as black.
                for i in 0..3 {
                    pixels[p + i] = (rgb[i] / alpha).round().min(255.0) as u8;
                }
                pixels[p + 3] = (alpha / 4.0 * 255.0).round() as u8;
            }
        }
    }
    pixels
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
        let p = |x| [x, 20., 1.];
        assert_eq!(
            lines,
            vec![(p(10.), p(12.)), (p(15.), p(18.)), (p(18.), p(20.))]
        );
    }

    #[test]
    fn purge_and_skirt_do_not_affect_framing() {
        let model = ";LAYER_CHANGE\n;TYPE:External perimeter\nG0 X50 Y50\nG1 X65 E2\nG1 Y70 E3\n";
        let extra = format!("G1 X200 E1\n;LAYER:0\n;TYPE:SKIRT\nG1 Y200 E2\nG92 E0\n{model}");
        let pixels = render(Cursor::new(model), SIDE).unwrap();
        assert!(pixels.rgba.chunks_exact(4).any(|p| p[3] == 255));
        assert_eq!(pixels, render(Cursor::new(extra), SIDE).unwrap());
        assert_ne!(
            pixels,
            render(Cursor::new(model.replace("Y70", "Y52")), SIDE).unwrap()
        );
    }

    #[test]
    fn unlabelled_purge_line_far_from_the_model_is_ignored() {
        // Our own calibration files have no layer or feature markers.
        let mut cube = String::from("G90\nM83\nG1 Z0.2\n");
        for layer in 0..40 {
            let z = 0.2 + layer as f32 * 0.2;
            cube += &format!("G1 Z{z}\nG0 X100 Y100\nG1 X120 E1\nG1 Y120 E1\nG1 X100 E1\nG1 Y100 E1\n");
        }
        let purged = format!("G90\nM83\nG0 X5 Y5 Z0.3\nG1 X5 Y150 E8\nG0 Z1\n{cube}");
        assert_eq!(render(Cursor::new(&cube), SIDE), render(Cursor::new(&purged), SIDE));
    }

    #[test]
    fn previews_follow_the_theme_and_report_the_filament_colour() {
        let model = "G90\nM83\nG0 X50 Y50 Z0.2\nG1 X70 E2\nG1 Y70 E2\nG1 X50 E2\nG1 Y50 E2\nG1 Z0.6\nG1 X70 E2\n";
        let tinted = format!("{model}; filament_colour = #E02020;#00FF00\n; filament_type = PETG;PLA\n");
        let plain = render(Cursor::new(model), SIDE).unwrap();
        let red = render(Cursor::new(tinted), SIDE).unwrap();
        assert_eq!((plain.filament.colour, red.filament.colour), (None, Some([0xE0, 0x20, 0x20])));
        // The filament colour is reported, not painted: every file uses the theme ramp.
        assert_eq!(plain.rgba, red.rgba);
        let lit = plain.rgba.chunks_exact(4).filter(|p| p[3] == 255);
        assert!(lit.clone().all(|p| p[1] >= p[0] && p[0] >= p[2]));
        assert!(lit.clone().any(|p| p[1] > 0x80));
        assert_eq!(parse_colour(" \"#0a0B0c\" "), Some([10, 11, 12]));
        assert_eq!(parse_colour("\"\""), None);
        assert_eq!(red.filament.material.as_deref(), Some("PETG"));
        assert_eq!(parse_material("\"PLA+\""), Some("PLA+".into()));
        assert_eq!(parse_material("<script>"), None);
        assert_eq!(parse_material("VeryLongMaterialName"), None);
    }

    #[test]
    fn ramp_ends_at_theme_colours() {
        assert_eq!(ramp(0.95).map(|c| c as u8), [0xC9, 0xF0, 0x4A]);
        assert_eq!(ramp(-1.0), ramp(0.0));
        assert_eq!(ramp(9.0), ramp(1.25));
    }

    #[test]
    fn large_preview_has_requested_size() {
        let model = "G90\nM83\nG0 X50 Y50 Z0.2\nG1 X70 E2\nG1 Y70 E2\n";
        assert_eq!(render(Cursor::new(model), LARGE_SIDE).unwrap().rgba.len(), LARGE_SIDE * LARGE_SIDE * 4);
    }

    #[test]
    fn clockwise_and_counterclockwise_arcs_follow_opposite_semicircles() {
        for (cmd, y) in [("G2", 5.), ("G3", -5.)] {
            let code = format!("{cmd} X10 Y0 I5 J0 E1\n");
            let mut lines = Vec::new();
            scan(&mut Cursor::new(code), |a, b, _| lines.push((a, b))).unwrap();
            assert!(lines
                .iter()
                .any(|(_, b)| (b[0] - 5.).abs() < 0.01 && (b[1] - y).abs() < 0.01));
            assert_eq!(lines.last().unwrap().1, [10., 0., 0.]);
        }
        assert!(render(Cursor::new("G3 I5 J0 E2"), SIDE).is_some());
    }

    #[test]
    fn no_invented_geometry() {
        assert!(render(Cursor::new("G0 X5\nG1 E2\nG1 X7 E1\n"), SIDE).is_none());
        assert!(render(Cursor::new(vec![255; 16000]), SIDE).is_none());
        assert!(render(Cursor::new("G1 X12 E1\nG2 X20 R4 E2"), SIDE).is_none());
    }


    #[test]
    fn unlabelled_skirt_next_to_the_model_is_ignored() {
        // The skirt shares 4 mm framing cells with the cube, so only the footprint test drops it.
        let mut cube = String::new();
        for layer in 0..30 {
            let z = 0.2 + layer as f32 * 0.2;
            cube += &format!("G1 Z{z}\nG0 X102 Y102\nG1 X122 E1\nG1 Y122 E1\nG1 X102 E1\nG1 Y102 E1\n");
        }
        let (head, rest) = cube.split_at(cube.find("G1 Z0.4").unwrap());
        let skirt = "G0 X100.5 Y100.5\nG1 X123.5 E1\nG1 Y123.5 E1\nG1 X100.5 E1\nG1 Y100.5 E1\n";
        let skirted = format!("G90\nM83\n{head}{skirt}{rest}");
        assert_eq!(render(Cursor::new(format!("G90\nM83\n{cube}")), SIDE), render(Cursor::new(skirted), SIDE));
    }

    #[test]
    fn long_single_moves_keep_the_whole_model() {
        // Our calibration files draw a 20 mm wall with one G1; slicers use short moves.
        let mut whole = String::from("G90\nM83\n");
        let mut chopped = whole.clone();
        for layer in 1..=30 {
            let z = layer as f32 * 0.2;
            whole += &format!("G1 Z{z}\nG0 X100 Y100\nG1 X120 E1\nG1 Y120 E1\nG1 X100 E1\nG1 Y100 E1\n");
            chopped += &format!("G1 Z{z}\nG0 X100 Y100\n");
            for (x, y) in (1..=20).map(|i| (100 + i, 100)).chain((1..=20).map(|i| (120, 100 + i)))
                .chain((1..=20).map(|i| (120 - i, 120))).chain((1..=20).map(|i| (100, 120 - i)))
            {
                chopped += &format!("G1 X{x} Y{y} E0.05\n");
            }
        }
        let solid = |code: &str| render(Cursor::new(code), SIDE).unwrap().rgba.chunks_exact(4).filter(|p| p[3] == 255).count();
        let (a, b) = (solid(&whole), solid(&chopped));
        assert!(a.abs_diff(b) * 50 < b, "{a} vs {b}");
    }
}
