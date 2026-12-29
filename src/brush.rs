use bytemuck::{Pod, Zeroable};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub fn to_premultiplied_rgba8(self) -> [u8; 4] {
        let a = self.a.clamp(0.0, 1.0);
        let r = (self.r.clamp(0.0, 1.0) * a * 255.0).round() as u8;
        let g = (self.g.clamp(0.0, 1.0) * a * 255.0).round() as u8;
        let b = (self.b.clamp(0.0, 1.0) * a * 255.0).round() as u8;
        let a8 = (a * 255.0).round() as u8;
        [r, g, b, a8]
    }

    pub fn from_premultiplied_rgba8(px: [u8; 4]) -> Self {
        let a = (px[3] as f32) / 255.0;
        if px[3] == 0 {
            return Self::rgba(0.0, 0.0, 0.0, 0.0);
        }
        Self {
            r: ((px[0] as f32) / 255.0 / a).clamp(0.0, 1.0),
            g: ((px[1] as f32) / 255.0 / a).clamp(0.0, 1.0),
            b: ((px[2] as f32) / 255.0 / a).clamp(0.0, 1.0),
            a,
        }
    }

    /// Applies subtle HSV hue/value jitter for more organic, painterly strokes.
    pub fn with_jitter(self, hue_shift: f32, value_shift: f32) -> Self {
        if hue_shift.abs() < 1e-4 && value_shift.abs() < 1e-4 {
            return self;
        }
        let (mut h, s, mut v) = rgb_to_hsv(self.r, self.g, self.b);
        h = (h + hue_shift).rem_euclid(1.0);
        v = (v + value_shift).clamp(0.0, 1.0);
        let (r, g, b) = hsv_to_rgb(h, s, v);
        Self {
            r,
            g,
            b,
            a: self.a,
        }
    }
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta < 1e-5 {
        0.0
    } else if max == r {
        ((g - b) / delta).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / delta + 2.0) / 6.0
    } else {
        ((r - g) / delta + 4.0) / 6.0
    };
    let s = if max < 1e-5 { 0.0 } else { delta / max };
    (h, s, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let i = (h * 6.0).floor() as i32;
    let f = h * 6.0 - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    match i.rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum BlendMode {
    Normal = 0,
    Erase = 1,
    Smudge = 2,
}

/// Optional grayscale brush tip mask (0.0 = transparent, 1.0 = full opacity).
#[derive(Clone, Debug)]
pub struct BrushTip {
    pub width: u32,
    pub height: u32,
    pub mask: Vec<f32>,
}

impl BrushTip {
    /// Creates a custom brush tip from row-major grayscale samples in `0.0..=1.0`.
    pub fn from_mask(width: u32, height: u32, mask: Vec<f32>) -> Result<Self, String> {
        if width < 2 || height < 2 {
            return Err("Brush tip dimensions must be at least 2x2".to_string());
        }
        if mask.len() != (width as usize) * (height as usize) {
            return Err("Brush tip mask length does not match width * height".to_string());
        }
        Ok(Self {
            width,
            height,
            mask,
        })
    }

    /// Generates an elliptical calligraphy nib tip.
    pub fn calligraphy(size: u32, aspect: f32) -> Self {
        let n = size.max(8);
        let a = aspect.clamp(0.15, 1.0);
        let half = (n as f32 - 1.0) * 0.5;
        let mut mask = vec![0.0_f32; (n * n) as usize];
        for y in 0..n {
            for x in 0..n {
                let nx = (x as f32 - half) / half;
                let ny = (y as f32 - half) / (half * a);
                let d = (nx * nx + ny * ny).sqrt();
                let v = (1.0 - smoothstep(0.75, 1.0, d)).clamp(0.0, 1.0);
                mask[(y * n + x) as usize] = v;
            }
        }
        Self {
            width: n,
            height: n,
            mask,
        }
    }

    /// Generates a deterministic grainy charcoal / pastel brush tip texture.
    pub fn charcoal(size: u32) -> Self {
        let n = size.max(16);
        let half = (n as f32 - 1.0) * 0.5;
        let mut mask = vec![0.0_f32; (n * n) as usize];
        for y in 0..n {
            for x in 0..n {
                let nx = (x as f32 - half) / half;
                let ny = (y as f32 - half) / half;
                let d = (nx * nx + ny * ny).sqrt();
                let radial = 1.0 - smoothstep(0.25, 1.0, d);
                if radial <= 0.0 {
                    continue;
                }
                let grain = hash01(
                    x.wrapping_mul(374761393)
                        .wrapping_add(y.wrapping_mul(668265263)),
                );
                let coarse = hash01(
                    (x / 3)
                        .wrapping_mul(2246822519)
                        .wrapping_add((y / 3).wrapping_mul(3266489917)),
                );
                let tex = 0.35 + 0.65 * (0.6 * grain + 0.4 * coarse);
                mask[(y * n + x) as usize] = (radial * tex).clamp(0.0, 1.0);
            }
        }
        Self {
            width: n,
            height: n,
            mask,
        }
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-5)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn hash01(mut x: u32) -> f32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x as f32) / (u32::MAX as f32)
}

#[derive(Clone, Copy, Debug)]
pub struct Brush {
    pub radius: f32,
    /// 0.0 = very soft edge, 1.0 = hard edge (used for procedural round tip).
    pub hardness: f32,
    /// Spacing between dabs as a fraction of the brush diameter (e.g. 0.08 = 8%).
    pub spacing: f32,
    /// Per-dab pigment deposit (`0.01..=1.0`). Lower values build up smoothly.
    pub flow: f32,
    pub color: Color,
    pub mode: BlendMode,
    /// Base dab rotation angle in radians.
    pub angle: f32,
    /// If true, rotates dab angle to follow the stroke direction.
    pub follow_direction: bool,
    /// Positional scatter as a fraction of brush radius (0.0 = none).
    pub scatter: f32,
    /// Random size variation in `0.0..=0.9`.
    pub size_jitter: f32,
    /// Subtle random HSV hue variation (`0.0..=0.5`).
    pub hue_jitter: f32,
    /// Subtle random HSV value variation (`0.0..=0.5`).
    pub value_jitter: f32,
    /// How strongly velocity thins the stroke (`0.0..=0.8`).
    pub velocity_thinning: f32,
    /// Mirror stroke horizontally / vertically across canvas center.
    pub symmetry_x: bool,
    pub symmetry_y: bool,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            radius: 16.0,
            hardness: 0.65,
            spacing: 0.1,
            flow: 1.0,
            color: Color::rgb(0.1, 0.1, 0.1),
            mode: BlendMode::Normal,
            angle: 0.0,
            follow_direction: false,
            scatter: 0.0,
            size_jitter: 0.0,
            hue_jitter: 0.0,
            value_jitter: 0.0,
            velocity_thinning: 0.0,
            symmetry_x: false,
            symmetry_y: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StrokePoint {
    pub x: f32,
    pub y: f32,
    /// Pen pressure in 0.0..=1.0.
    pub pressure: f32,
    /// Pen tilt X in -1.0..=1.0.
    pub tilt_x: f32,
    /// Pen tilt Y in -1.0..=1.0.
    pub tilt_y: f32,
}

impl StrokePoint {
    pub const fn new(x: f32, y: f32, pressure: f32) -> Self {
        Self {
            x,
            y,
            pressure,
            tilt_x: 0.0,
            tilt_y: 0.0,
        }
    }

    pub const fn with_tilt(x: f32, y: f32, pressure: f32, tilt_x: f32, tilt_y: f32) -> Self {
        Self {
            x,
            y,
            pressure,
            tilt_x,
            tilt_y,
        }
    }
}

/// GPU layout matching `struct Dab` in `src/shaders/brush.wgsl` (48 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct BrushDab {
    pub pos: [f32; 2],
    pub radius: f32,
    pub hardness: f32,
    pub color: [f32; 4],
    pub mode: u32,
    pub angle: f32,
    pub tip_width: u32,
    pub tip_height: u32,
}

impl BrushDab {
    pub fn from_brush(brush: &Brush, x: f32, y: f32, pressure: f32) -> Self {
        Self::from_brush_with_angle(brush, x, y, pressure, brush.angle, 0, 0)
    }

    pub fn from_brush_with_angle(
        brush: &Brush,
        x: f32,
        y: f32,
        pressure: f32,
        angle: f32,
        tip_width: u32,
        tip_height: u32,
    ) -> Self {
        let p = pressure.clamp(0.05, 1.0);
        let radius = (brush.radius * (0.25 + 0.75 * p)).max(0.5);
        let alpha = (brush.color.a * brush.flow.clamp(0.01, 1.0) * (0.3 + 0.7 * p)).clamp(0.0, 1.0);
        Self {
            pos: [x, y],
            radius,
            hardness: brush.hardness.clamp(0.0, 1.0),
            color: [brush.color.r, brush.color.g, brush.color.b, alpha],
            mode: brush.mode as u32,
            angle,
            tip_width,
            tip_height,
        }
    }
}

/// Tracks an active stroke using quadratic Bezier curve fitting, velocity shaping, tilt, and jitter.
pub struct StrokeBuilder {
    brush: Brush,
    prev_mid: Option<[f32; 2]>,
    prev_ctrl: Option<[f32; 2]>,
    last_pressure: f32,
    last_tilt: [f32; 2],
    remainder: f32,
    /// Smoothing factor in 0.0..=0.95 (0.0 = raw input, higher = smoother lag).
    stabilizer: f32,
    filtered_pos: Option<[f32; 2]>,
    dab_index: u32,
    tip_width: u32,
    tip_height: u32,
}

impl StrokeBuilder {
    pub fn new(brush: Brush) -> Self {
        Self::with_options(brush, 0.0, 0, 0)
    }

    pub fn with_stabilizer(brush: Brush, stabilizer: f32) -> Self {
        Self::with_options(brush, stabilizer, 0, 0)
    }

    pub fn with_options(brush: Brush, stabilizer: f32, tip_width: u32, tip_height: u32) -> Self {
        Self {
            brush,
            prev_mid: None,
            prev_ctrl: None,
            last_pressure: 1.0,
            last_tilt: [0.0, 0.0],
            remainder: 0.0,
            stabilizer: stabilizer.clamp(0.0, 0.95),
            filtered_pos: None,
            dab_index: 0,
            tip_width,
            tip_height,
        }
    }

    fn emit_dab(
        &mut self,
        x: f32,
        y: f32,
        pressure: f32,
        tilt: [f32; 2],
        speed: f32,
        dir_angle: f32,
    ) -> BrushDab {
        let idx = self.dab_index;
        self.dab_index = self.dab_index.wrapping_add(1);

        let mut px = x;
        let mut py = y;
        let mut radius_scale = 1.0;

        if self.brush.scatter > 0.0 {
            let rx = hash01(idx.wrapping_mul(747796405).wrapping_add(2891336453)) * 2.0 - 1.0;
            let ry = hash01(idx.wrapping_mul(1103515245).wrapping_add(12345)) * 2.0 - 1.0;
            let max_off = self.brush.radius * self.brush.scatter;
            px += rx * max_off;
            py += ry * max_off;
        }

        if self.brush.size_jitter > 0.0 {
            let rj = hash01(idx.wrapping_mul(2246822519).wrapping_add(3266489917));
            let j = self.brush.size_jitter.clamp(0.0, 0.9);
            radius_scale *= 1.0 - rj * j;
        }

        // Velocity thinning: fast flicks taper naturally like ink.
        if self.brush.velocity_thinning > 0.0 {
            let norm_speed = (speed / 48.0).clamp(0.0, 1.0);
            radius_scale *= 1.0 - norm_speed * self.brush.velocity_thinning.clamp(0.0, 0.8);
        }

        // Pen tilt subtly broadens the stroke (shading angle).
        let tilt_mag = (tilt[0] * tilt[0] + tilt[1] * tilt[1]).sqrt().clamp(0.0, 1.0);
        radius_scale *= 1.0 + tilt_mag * 0.45;

        let angle = if self.brush.follow_direction {
            self.brush.angle + dir_angle
        } else if tilt_mag > 0.08 {
            self.brush.angle + tilt[1].atan2(tilt[0])
        } else {
            self.brush.angle
        };

        let hue_off = if self.brush.hue_jitter > 0.0 {
            (hash01(idx.wrapping_mul(1597334677).wrapping_add(3812015801)) * 2.0 - 1.0)
                * self.brush.hue_jitter.clamp(0.0, 0.5)
        } else {
            0.0
        };
        let val_off = if self.brush.value_jitter > 0.0 {
            (hash01(idx.wrapping_mul(3266489917).wrapping_add(668265263)) * 2.0 - 1.0)
                * self.brush.value_jitter.clamp(0.0, 0.5)
        } else {
            0.0
        };
        let jittered = self.brush.color.with_jitter(hue_off, val_off);

        let mut dab = BrushDab::from_brush_with_angle(
            &self.brush,
            px,
            py,
            pressure,
            angle,
            self.tip_width,
            self.tip_height,
        );
        dab.color[0] = jittered.r;
        dab.color[1] = jittered.g;
        dab.color[2] = jittered.b;
        dab.radius = (dab.radius * radius_scale).max(0.5);
        dab
    }

    pub fn push(&mut self, point: StrokePoint) -> Vec<BrushDab> {
        let mut dabs = Vec::new();
        let raw = [point.x, point.y];
        let curr = if let Some(prev_f) = self.filtered_pos {
            let alpha = 1.0 - self.stabilizer;
            [
                prev_f[0] + (raw[0] - prev_f[0]) * alpha,
                prev_f[1] + (raw[1] - prev_f[1]) * alpha,
            ]
        } else {
            raw
        };
        self.filtered_pos = Some(curr);
        let curr_p = point.pressure.clamp(0.0, 1.0);
        let curr_tilt = [point.tilt_x.clamp(-1.0, 1.0), point.tilt_y.clamp(-1.0, 1.0)];

        let (Some(p0), Some(p1)) = (self.prev_mid, self.prev_ctrl) else {
            dabs.push(self.emit_dab(curr[0], curr[1], curr_p, curr_tilt, 0.0, 0.0));
            self.prev_mid = Some(curr);
            self.prev_ctrl = Some(curr);
            self.last_pressure = curr_p;
            self.last_tilt = curr_tilt;
            self.remainder = 0.0;
            return dabs;
        };

        // Midpoint quadratic Bezier curve (p0 -> p1 -> p2) eliminates polygonal corners.
        let p2 = [0.5 * (p1[0] + curr[0]), 0.5 * (p1[1] + curr[1])];
        let est_len = (p1[0] - p0[0]).hypot(p1[1] - p0[1]) + (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
        if est_len < 0.15 {
            return dabs;
        }

        let avg_p = 0.5 * (self.last_pressure + curr_p);
        let est_radius = (self.brush.radius * (0.25 + 0.75 * avg_p.clamp(0.05, 1.0))).max(0.5);
        let step = (est_radius * 2.0 * self.brush.spacing.max(0.02)).max(0.5);
        let samples = ((est_len / 2.0).ceil() as usize).clamp(3, 24);
        let mut last = p0;

        for i in 1..=samples {
            let t = i as f32 / samples as f32;
            let omt = 1.0 - t;
            let qx = omt * omt * p0[0] + 2.0 * omt * t * p1[0] + t * t * p2[0];
            let qy = omt * omt * p0[1] + 2.0 * omt * t * p1[1] + t * t * p2[1];
            let dx = qx - last[0];
            let dy = qy - last[1];
            let seg_len = (dx * dx + dy * dy).sqrt();
            if seg_len < 1e-4 {
                continue;
            }
            let dir_angle = dy.atan2(dx);
            let mut traveled = step - self.remainder;
            while traveled <= seg_len {
                let s = traveled / seg_len;
                let x = last[0] + dx * s;
                let y = last[1] + dy * s;
                let p = self.last_pressure + (curr_p - self.last_pressure) * t;
                let tilt = [
                    self.last_tilt[0] + (curr_tilt[0] - self.last_tilt[0]) * t,
                    self.last_tilt[1] + (curr_tilt[1] - self.last_tilt[1]) * t,
                ];
                dabs.push(self.emit_dab(x, y, p, tilt, est_len, dir_angle));
                traveled += step;
            }
            self.remainder = seg_len - (traveled - step);
            last = [qx, qy];
        }

        self.prev_mid = Some(p2);
        self.prev_ctrl = Some(curr);
        self.last_pressure = curr_p;
        self.last_tilt = curr_tilt;
        dabs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stabilizer_smooths_jitter() {
        let brush = Brush::default();
        let mut raw_builder = StrokeBuilder::with_stabilizer(brush, 0.0);
        let mut smooth_builder = StrokeBuilder::with_stabilizer(brush, 0.75);

        let pts = [
            StrokePoint::new(0.0, 0.0, 1.0),
            StrokePoint::new(20.0, 20.0, 1.0),
            StrokePoint::new(40.0, 0.0, 1.0),
            StrokePoint::new(60.0, 20.0, 1.0),
        ];

        let raw_dabs: Vec<_> = pts.iter().flat_map(|&p| raw_builder.push(p)).collect();
        let smooth_dabs: Vec<_> = pts.iter().flat_map(|&p| smooth_builder.push(p)).collect();

        let max_y = |dabs: &[BrushDab]| dabs.iter().map(|d| d.pos[1]).fold(0.0_f32, f32::max);
        assert!(max_y(&smooth_dabs) < max_y(&raw_dabs));
    }

    #[test]
    fn charcoal_tip_has_valid_bounds() {
        let tip = BrushTip::charcoal(32);
        assert_eq!(tip.mask.len(), 32 * 32);
        assert!(tip.mask.iter().all(|&v| (0.0..=1.0).contains(&v)));
        assert!(tip.mask.iter().any(|&v| v > 0.3));
    }

    #[test]
    fn color_premul_roundtrip() {
        let c = Color::rgba(0.8, 0.4, 0.2, 0.5);
        let pm = c.to_premultiplied_rgba8();
        let back = Color::from_premultiplied_rgba8(pm);
        assert!((back.r - c.r).abs() < 0.03);
        assert!((back.g - c.g).abs() < 0.03);
        assert!((back.b - c.b).abs() < 0.03);
        assert!((back.a - c.a).abs() < 0.02);
    }

    #[test]
    fn flow_scales_dab_alpha_independently_of_color() {
        let brush = Brush {
            flow: 0.25,
            color: Color::rgba(0.5, 0.2, 0.8, 1.0),
            ..Default::default()
        };
        let dab = BrushDab::from_brush(&brush, 10.0, 10.0, 1.0);
        assert!((dab.color[3] - 0.25).abs() < 1e-4);
    }

    #[test]
    fn tilt_broadens_dab_radius() {
        let brush = Brush::default();
        let mut flat = StrokeBuilder::new(brush);
        let mut tilted = StrokeBuilder::new(brush);
        let d0 = flat.push(StrokePoint::with_tilt(50.0, 50.0, 1.0, 0.0, 0.0));
        let d1 = tilted.push(StrokePoint::with_tilt(50.0, 50.0, 1.0, 0.8, 0.6));
        assert!(d1[0].radius > d0[0].radius);
    }
}
