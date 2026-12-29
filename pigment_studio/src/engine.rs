use std::collections::HashSet;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

pub const TILE_SIZE: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrushPresetKind {
    Ink,
    Airbrush,
    Pencil,
    Charcoal,
    Smudge,
    Watercolor,
}

impl BrushPresetKind {
    pub const ALL: [BrushPresetKind; 6] = [
        Self::Ink,
        Self::Airbrush,
        Self::Pencil,
        Self::Charcoal,
        Self::Smudge,
        Self::Watercolor,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ink => "Mürekkep",
            Self::Airbrush => "Airbrush",
            Self::Pencil => "Kalem",
            Self::Charcoal => "Kömür",
            Self::Smudge => "Dağıt",
            Self::Watercolor => "Suluboya",
        }
    }

    pub fn defaults(self) -> (f32, f32, f32) {
        // (radius, hardness, opacity)
        match self {
            Self::Ink => (8.0, 0.92, 1.0),
            Self::Airbrush => (36.0, 0.0, 0.45),
            Self::Pencil => (6.0, 0.55, 0.72),
            Self::Charcoal => (24.0, 0.25, 0.65),
            Self::Smudge => (22.0, 0.15, 0.55),
            Self::Watercolor => (30.0, 0.1, 0.35),
        }
    }

    pub fn grain(self) -> f32 {
        match self {
            Self::Pencil => 0.42,
            Self::Charcoal => 0.55,
            Self::Watercolor => 0.25,
            _ => 0.0,
        }
    }

    pub fn flow(self) -> f32 {
        match self {
            Self::Airbrush => 0.14,
            Self::Watercolor => 0.18,
            Self::Charcoal => 0.45,
            Self::Pencil => 0.55,
            Self::Smudge => 0.5,
            Self::Ink => 1.0,
        }
    }
}

fn hash01(mut x: u32) -> f32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x as f32) / (u32::MAX as f32)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Brush,
    Eraser,
    Bucket,
    Picker,
}

impl Tool {
    pub fn label(self) -> &'static str {
        match self {
            Self::Brush => "Fırça (B)",
            Self::Eraser => "Silgi (E)",
            Self::Bucket => "Kova (G)",
            Self::Picker => "Damlalık (I)",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::Brush => "B",
            Self::Eraser => "E",
            Self::Bucket => "G",
            Self::Picker => "I",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Layer {
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    pub alpha_lock: bool,
    /// Premultiplied RGBA8 pixels (`width * height * 4`).
    pub pixels: Vec<u8>,
}

impl Layer {
    pub fn filled(name: impl Into<String>, width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * 4);
        for _ in 0..(width as usize) * (height as usize) {
            pixels.extend_from_slice(&rgba);
        }
        Self {
            name: name.into(),
            visible: true,
            opacity: 1.0,
            alpha_lock: false,
            pixels,
        }
    }

    pub fn transparent(name: impl Into<String>, width: u32, height: u32) -> Self {
        Self::filled(name, width, height, [0, 0, 0, 0])
    }
}

#[derive(Clone)]
struct TileBackup {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

#[derive(Clone)]
struct HistoryEntry {
    layer_index: usize,
    before: Vec<TileBackup>,
    after: Vec<TileBackup>,
}

struct ActiveStroke {
    layer_index: usize,
    /// Last 2 smoothed points for quadratic Bezier curve interpolation.
    prev_mid: [f32; 2],
    prev_ctrl: [f32; 2],
    filtered_pos: [f32; 2],
    remainder: f32,
    backed_up: HashSet<(u32, u32)>,
    saved_rects: Vec<DirtyRect>,
    before: Vec<TileBackup>,
}

fn union_rect(a: Option<DirtyRect>, b: DirtyRect) -> DirtyRect {
    let Some(a) = a else {
        return b;
    };
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    DirtyRect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    }
}

pub struct PaintDoc {
    pub width: u32,
    pub height: u32,
    pub layers: Vec<Layer>,
    pub active_layer: usize,
    /// Straight RGBA8 composited image ready for `renderer.update_texture`.
    pub composite: Vec<u8>,
    pub dirty: bool,
    dirty_rect: Option<DirtyRect>,
    pub last_recomposite_ms: f32,
    active_stroke: Option<ActiveStroke>,
    undo_stack: Vec<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
}

impl PaintDoc {
    pub fn new(width: u32, height: u32) -> Self {
        let bg = Layer::filled("Arka Plan", width, height, [250, 248, 243, 255]);
        let draw = Layer::transparent("Çizim 1", width, height);
        let mut doc = Self {
            width,
            height,
            layers: vec![bg, draw],
            active_layer: 1,
            composite: vec![0; (width as usize) * (height as usize) * 4],
            dirty: true,
            dirty_rect: Some(DirtyRect {
                x: 0,
                y: 0,
                width,
                height,
            }),
            last_recomposite_ms: 0.0,
            active_stroke: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        };
        doc.recomposite();
        doc
    }

    fn mark_dirty_full(&mut self) {
        self.dirty = true;
        self.dirty_rect = Some(DirtyRect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        });
    }

    fn mark_dirty_rect(&mut self, rect: DirtyRect) {
        self.dirty = true;
        self.dirty_rect = Some(union_rect(self.dirty_rect, rect));
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    pub fn add_layer(&mut self) {
        let n = self.layers.len();
        self.layers
            .push(Layer::transparent(format!("Çizim {n}"), self.width, self.height));
        self.active_layer = self.layers.len() - 1;
        self.mark_dirty_full();
    }

    pub fn remove_active_layer(&mut self) {
        if self.layers.len() <= 1 {
            return;
        }
        self.layers.remove(self.active_layer);
        if self.active_layer >= self.layers.len() {
            self.active_layer = self.layers.len() - 1;
        }
        self.mark_dirty_full();
    }

    pub fn clear_active_layer(&mut self) {
        let idx = self.active_layer;
        let full = self.covered_tiles(DirtyRect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        });
        let before = self.snapshot_tiles(idx, &full);
        self.layers[idx].pixels.fill(0);
        let after = self.snapshot_tiles(idx, &full);
        self.push_history(HistoryEntry {
            layer_index: idx,
            before,
            after,
        });
        self.mark_dirty_full();
    }

    pub fn toggle_layer_visibility(&mut self, idx: usize) {
        if let Some(layer) = self.layers.get_mut(idx) {
            layer.visible = !layer.visible;
            self.mark_dirty_full();
        }
    }

    pub fn begin_stroke(
        &mut self,
        x: f32,
        y: f32,
        radius: f32,
        hardness: f32,
        color: [f32; 4],
        erase: bool,
        preset: BrushPresetKind,
        symmetry_x: bool,
    ) {
        let idx = self.active_layer;
        let mut stroke = ActiveStroke {
            layer_index: idx,
            prev_mid: [x, y],
            prev_ctrl: [x, y],
            filtered_pos: [x, y],
            remainder: 0.0,
            backed_up: HashSet::new(),
            saved_rects: Vec::new(),
            before: Vec::new(),
        };
        let flow = if erase { 1.0 } else { preset.flow() };
        let grain = if erase { 0.0 } else { preset.grain() };
        let smudge = !erase && preset == BrushPresetKind::Smudge;
        let mut c = color;
        c[3] = (c[3] * flow).clamp(0.01, 1.0);
        if let Some(r) = self.stamp_with_backup(
            &mut stroke,
            x,
            y,
            radius,
            hardness,
            c,
            erase,
            smudge,
            grain,
            0.0,
            0.0,
        ) {
            self.mark_dirty_rect(r);
        }
        if symmetry_x {
            let mx = self.width as f32 - x;
            if let Some(r) = self.stamp_with_backup(
                &mut stroke,
                mx,
                y,
                radius,
                hardness,
                c,
                erase,
                smudge,
                grain,
                0.0,
                0.0,
            ) {
                self.mark_dirty_rect(r);
            }
        }
        self.active_stroke = Some(stroke);
    }

    pub fn push_stroke(
        &mut self,
        x: f32,
        y: f32,
        radius: f32,
        hardness: f32,
        color: [f32; 4],
        erase: bool,
        preset: BrushPresetKind,
        symmetry_x: bool,
    ) {
        let Some(mut stroke) = self.active_stroke.take() else {
            return;
        };

        // Light stabilizer smoothing before Bezier curve fitting.
        let alpha = match preset {
            BrushPresetKind::Ink => 0.42,
            _ => 0.55,
        };
        let fx = stroke.filtered_pos[0] + (x - stroke.filtered_pos[0]) * alpha;
        let fy = stroke.filtered_pos[1] + (y - stroke.filtered_pos[1]) * alpha;
        stroke.filtered_pos = [fx, fy];

        let p0 = stroke.prev_mid;
        let p1 = stroke.prev_ctrl;
        let p2 = [0.5 * (p1[0] + fx), 0.5 * (p1[1] + fy)];

        let flow = if erase { 1.0 } else { preset.flow() };
        let grain = if erase { 0.0 } else { preset.grain() };
        let smudge = !erase && preset == BrushPresetKind::Smudge;
        let mut c = color;
        c[3] = (c[3] * flow).clamp(0.01, 1.0);

        // Subdivide quadratic Bezier (p0 -> p1 -> p2) into fine arcs so crescents stay smooth.
        let est_len = ((p1[0] - p0[0]).hypot(p1[1] - p0[1]))
            + ((p2[0] - p1[0]).hypot(p2[1] - p1[1]));
        if est_len >= 0.4 {
            let step = (radius * 0.14).max(0.75);
            let samples = ((est_len / 2.5).ceil() as usize).clamp(3, 18);
            let mut last = p0;
            let mut dirty: Option<DirtyRect> = None;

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
                let dir_x = dx / seg_len;
                let dir_y = dy / seg_len;

                let mut traveled = step - stroke.remainder;
                while traveled <= seg_len {
                    let s = traveled / seg_len;
                    let sx = last[0] + dx * s;
                    let sy = last[1] + dy * s;
                    if let Some(r) = self.stamp_with_backup(
                        &mut stroke,
                        sx,
                        sy,
                        radius,
                        hardness,
                        c,
                        erase,
                        smudge,
                        grain,
                        dir_x,
                        dir_y,
                    ) {
                        dirty = Some(union_rect(dirty, r));
                    }
                    if symmetry_x {
                        let mx = self.width as f32 - sx;
                        if let Some(r) = self.stamp_with_backup(
                            &mut stroke,
                            mx,
                            sy,
                            radius,
                            hardness,
                            c,
                            erase,
                            smudge,
                            grain,
                            -dir_x,
                            dir_y,
                        ) {
                            dirty = Some(union_rect(dirty, r));
                        }
                    }
                    traveled += step;
                }
                stroke.remainder = seg_len - (traveled - step);
                last = [qx, qy];
            }

            if let Some(r) = dirty {
                self.mark_dirty_rect(r);
            }
            stroke.prev_mid = p2;
            stroke.prev_ctrl = [fx, fy];
        }

        self.active_stroke = Some(stroke);
    }

    pub fn end_stroke(&mut self) {
        let Some(stroke) = self.active_stroke.take() else {
            return;
        };
        if stroke.saved_rects.is_empty() {
            return;
        }
        let after = self.snapshot_tiles(stroke.layer_index, &stroke.saved_rects);
        self.push_history(HistoryEntry {
            layer_index: stroke.layer_index,
            before: stroke.before,
            after,
        });
    }

    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.undo_stack.pop() else {
            return false;
        };
        for b in &entry.before {
            self.mark_dirty_rect(DirtyRect {
                x: b.x,
                y: b.y,
                width: b.width,
                height: b.height,
            });
        }
        self.restore_tiles(entry.layer_index, &entry.before);
        self.redo_stack.push(entry);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(entry) = self.redo_stack.pop() else {
            return false;
        };
        for b in &entry.after {
            self.mark_dirty_rect(DirtyRect {
                x: b.x,
                y: b.y,
                width: b.width,
                height: b.height,
            });
        }
        self.restore_tiles(entry.layer_index, &entry.after);
        self.undo_stack.push(entry);
        true
    }

    pub fn pick_color(&self, x: u32, y: u32) -> [f32; 4] {
        if x >= self.width || y >= self.height {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let i = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.composite[i] as f32 / 255.0,
            self.composite[i + 1] as f32 / 255.0,
            self.composite[i + 2] as f32 / 255.0,
            self.composite[i + 3] as f32 / 255.0,
        ]
    }

    pub fn flood_fill(&mut self, start_x: u32, start_y: u32, color: [f32; 4], tolerance: u8) {
        if start_x >= self.width || start_y >= self.height {
            return;
        }
        let idx = self.active_layer;
        let w = self.width as usize;
        let h = self.height as usize;

        let a = color[3].clamp(0.0, 1.0);
        let fill = [
            (color[0].clamp(0.0, 1.0) * a * 255.0).round() as u8,
            (color[1].clamp(0.0, 1.0) * a * 255.0).round() as u8,
            (color[2].clamp(0.0, 1.0) * a * 255.0).round() as u8,
            (a * 255.0).round() as u8,
        ];

        let si = ((start_y as usize) * w + (start_x as usize)) * 4;
        let target = [
            self.layers[idx].pixels[si],
            self.layers[idx].pixels[si + 1],
            self.layers[idx].pixels[si + 2],
            self.layers[idx].pixels[si + 3],
        ];
        if target == fill {
            return;
        }

        let tol = tolerance as i32;
        let mut visited = vec![false; w * h];
        let mut stack = vec![(start_x, start_y)];
        visited[(start_y as usize) * w + (start_x as usize)] = true;
        let mut touched_pts = Vec::new();
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (start_x, start_y, start_x + 1, start_y + 1);

        while let Some((x, y)) = stack.pop() {
            touched_pts.push((x, y));
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x + 1);
            max_y = max_y.max(y + 1);

            for (nx, ny) in [
                x.checked_sub(1).map(|v| (v, y)),
                (x + 1 < self.width).then_some((x + 1, y)),
                y.checked_sub(1).map(|v| (x, v)),
                (y + 1 < self.height).then_some((x, y + 1)),
            ]
            .into_iter()
            .flatten()
            {
                let vi = (ny as usize) * w + (nx as usize);
                if visited[vi] {
                    continue;
                }
                let pi = vi * 4;
                let px = &self.layers[idx].pixels[pi..pi + 4];
                if (px[0] as i32 - target[0] as i32).abs() <= tol
                    && (px[1] as i32 - target[1] as i32).abs() <= tol
                    && (px[2] as i32 - target[2] as i32).abs() <= tol
                    && (px[3] as i32 - target[3] as i32).abs() <= tol
                {
                    visited[vi] = true;
                    stack.push((nx, ny));
                }
            }
        }

        let dirty = DirtyRect {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        };
        let tiles = self.covered_tiles(dirty);
        let before = self.snapshot_tiles(idx, &tiles);
        for (x, y) in touched_pts {
            let pi = ((y as usize) * w + (x as usize)) * 4;
            self.layers[idx].pixels[pi..pi + 4].copy_from_slice(&fill);
        }
        let after = self.snapshot_tiles(idx, &tiles);
        self.push_history(HistoryEntry {
            layer_index: idx,
            before,
            after,
        });
        self.mark_dirty_rect(dirty);
    }

    /// Recomposites ONLY the dirty rectangle and returns the updated region.
    pub fn recomposite(&mut self) -> Option<DirtyRect> {
        let t0 = std::time::Instant::now();
        let Some(rect) = self.dirty_rect.take() else {
            self.dirty = false;
            return None;
        };

        let x0 = rect.x.min(self.width);
        let y0 = rect.y.min(self.height);
        let x1 = (rect.x + rect.width).min(self.width);
        let y1 = (rect.y + rect.height).min(self.height);
        let stride = (self.width as usize) * 4;

        for y in y0..y1 {
            let row_off = (y as usize) * stride;
            for x in x0..x1 {
                let p = row_off + (x as usize) * 4;
                let (mut ar, mut ag, mut ab, mut aa) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);

                for layer in &self.layers {
                    if !layer.visible || layer.opacity <= 0.001 {
                        continue;
                    }
                    let op = layer.opacity.clamp(0.0, 1.0);
                    let sa = (layer.pixels[p + 3] as f32 / 255.0) * op;
                    if sa <= 0.0001 {
                        continue;
                    }
                    let sr = (layer.pixels[p] as f32 / 255.0) * op;
                    let sg = (layer.pixels[p + 1] as f32 / 255.0) * op;
                    let sb = (layer.pixels[p + 2] as f32 / 255.0) * op;
                    let inv = 1.0 - sa;
                    ar = sr + ar * inv;
                    ag = sg + ag * inv;
                    ab = sb + ab * inv;
                    aa = sa + aa * inv;
                }

                if aa <= 0.0001 {
                    self.composite[p..p + 4].copy_from_slice(&[0, 0, 0, 0]);
                } else {
                    let inv_a = 1.0 / aa;
                    self.composite[p] = ((ar * inv_a).clamp(0.0, 1.0) * 255.0).round() as u8;
                    self.composite[p + 1] = ((ag * inv_a).clamp(0.0, 1.0) * 255.0).round() as u8;
                    self.composite[p + 2] = ((ab * inv_a).clamp(0.0, 1.0) * 255.0).round() as u8;
                    self.composite[p + 3] = (aa.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
        }

        self.last_recomposite_ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.dirty = false;
        if x1 > x0 && y1 > y0 {
            Some(DirtyRect {
                x: x0,
                y: y0,
                width: x1 - x0,
                height: y1 - y0,
            })
        } else {
            None
        }
    }

    /// Extracts a tightly packed RGBA8 sub-rectangle from `composite` for partial GPU upload.
    pub fn extract_composite_rect(&self, rect: DirtyRect) -> Vec<u8> {
        let row_bytes = (rect.width as usize) * 4;
        let stride = (self.width as usize) * 4;
        let mut patch = Vec::with_capacity(row_bytes * (rect.height as usize));
        for row in 0..rect.height {
            let y = (rect.y + row) as usize;
            let start = y * stride + (rect.x as usize) * 4;
            patch.extend_from_slice(&self.composite[start..start + row_bytes]);
        }
        patch
    }

    pub fn save_png<P: AsRef<Path>>(&mut self, path: P) -> Result<(), String> {
        if self.dirty {
            self.recomposite();
        }
        let file = File::create(path).map_err(|e| format!("Kaydedilemedi: {e}"))?;
        let mut enc = png::Encoder::new(BufWriter::new(file), self.width, self.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| format!("PNG başlık hatası: {e}"))?;
        writer
            .write_image_data(&self.composite)
            .map_err(|e| format!("PNG yazma hatası: {e}"))?;
        Ok(())
    }

    fn push_history(&mut self, entry: HistoryEntry) {
        self.redo_stack.clear();
        if self.undo_stack.len() >= 40 {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(entry);
    }

    #[allow(clippy::too_many_arguments)]
    fn stamp_with_backup(
        &mut self,
        stroke: &mut ActiveStroke,
        cx: f32,
        cy: f32,
        radius: f32,
        hardness: f32,
        color: [f32; 4],
        erase: bool,
        smudge: bool,
        grain: f32,
        dir_x: f32,
        dir_y: f32,
    ) -> Option<DirtyRect> {
        let r = radius.max(1.0);
        let x0 = (cx - r - 1.0).floor().max(0.0) as u32;
        let y0 = (cy - r - 1.0).floor().max(0.0) as u32;
        let x1 = ((cx + r + 1.0).ceil().max(0.0) as u32).min(self.width);
        let y1 = ((cy + r + 1.0).ceil().max(0.0) as u32).min(self.height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }

        let rect = DirtyRect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        let tx0 = x0 / TILE_SIZE;
        let ty0 = y0 / TILE_SIZE;
        let tx1 = (x1 - 1) / TILE_SIZE;
        let ty1 = (y1 - 1) / TILE_SIZE;
        let mut new_tiles: Option<Vec<DirtyRect>> = None;
        for ty in ty0..=ty1 {
            let y = ty * TILE_SIZE;
            let h = TILE_SIZE.min(self.height - y);
            for tx in tx0..=tx1 {
                let x = tx * TILE_SIZE;
                if stroke.backed_up.insert((x, y)) {
                    let w = TILE_SIZE.min(self.width - x);
                    new_tiles.get_or_insert_with(Vec::new).push(DirtyRect {
                        x,
                        y,
                        width: w,
                        height: h,
                    });
                }
            }
        }
        if let Some(tiles) = new_tiles {
            let backups = self.snapshot_tiles(stroke.layer_index, &tiles);
            stroke.saved_rects.extend_from_slice(&tiles);
            stroke.before.extend(backups);
        }

        let layer = &mut self.layers[stroke.layer_index];
        let alpha_lock = layer.alpha_lock;
        let w = self.width as usize;
        let inner = hardness.clamp(0.0, 0.99);
        let r_sq = r * r;
        let inv_r = 1.0 / r;
        let inv_range = 1.0 / (1.0 - inner);
        let src_a = color[3];
        let src_r = color[0];
        let src_g = color[1];
        let src_b = color[2];
        let pull = (r * 0.25).max(1.0);
        let max_x = (self.width as i32) - 1;
        let max_y = (self.height as i32) - 1;

        for y in y0..y1 {
            let dy = y as f32 + 0.5 - cy;
            let dy_sq = dy * dy;
            let row_off = (y as usize) * w;
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let d_sq = dx * dx + dy_sq;
                if d_sq > r_sq {
                    continue;
                }
                let dist = d_sq.sqrt();
                let norm = dist * inv_r;
                let t = ((norm - inner) * inv_range).clamp(0.0, 1.0);
                let mut edge = 1.0 - t * t * (3.0 - 2.0 * t);
                if grain > 0.0 {
                    let g = hash01(x.wrapping_mul(374761393).wrapping_add(y.wrapping_mul(668265263)));
                    edge *= 1.0 - grain * (1.0 - g);
                }
                let sa = (src_a * edge).clamp(0.0, 1.0);
                if sa <= 0.001 {
                    continue;
                }

                let pi = (row_off + (x as usize)) * 4;
                let orig_r = layer.pixels[pi] as f32 * (1.0 / 255.0);
                let orig_g = layer.pixels[pi + 1] as f32 * (1.0 / 255.0);
                let orig_b = layer.pixels[pi + 2] as f32 * (1.0 / 255.0);
                let orig_a = layer.pixels[pi + 3] as f32 * (1.0 / 255.0);

                let (mut dr, mut dg, mut db, mut da) = if erase {
                    let keep = 1.0 - sa;
                    (orig_r * keep, orig_g * keep, orig_b * keep, orig_a * keep)
                } else if smudge {
                    let sx = ((x as f32) - dir_x * pull).round().clamp(0.0, max_x as f32) as usize;
                    let sy = ((y as f32) - dir_y * pull).round().clamp(0.0, max_y as f32) as usize;
                    let si = (sy * w + sx) * 4;
                    let pr = layer.pixels[si] as f32 * (1.0 / 255.0);
                    let pg = layer.pixels[si + 1] as f32 * (1.0 / 255.0);
                    let pb = layer.pixels[si + 2] as f32 * (1.0 / 255.0);
                    let pa = layer.pixels[si + 3] as f32 * (1.0 / 255.0);
                    let inv = 1.0 - sa;
                    (
                        orig_r * inv + pr * sa,
                        orig_g * inv + pg * sa,
                        orig_b * inv + pb * sa,
                        orig_a * inv + pa * sa,
                    )
                } else {
                    let inv = 1.0 - sa;
                    (
                        src_r * sa + orig_r * inv,
                        src_g * sa + orig_g * inv,
                        src_b * sa + orig_b * inv,
                        sa + orig_a * inv,
                    )
                };

                if alpha_lock {
                    if da > 0.0001 {
                        let scale = orig_a / da;
                        dr = (dr * scale).clamp(0.0, 1.0);
                        dg = (dg * scale).clamp(0.0, 1.0);
                        db = (db * scale).clamp(0.0, 1.0);
                    }
                    da = orig_a;
                }

                layer.pixels[pi] = (dr.clamp(0.0, 1.0) * 255.0).round() as u8;
                layer.pixels[pi + 1] = (dg.clamp(0.0, 1.0) * 255.0).round() as u8;
                layer.pixels[pi + 2] = (db.clamp(0.0, 1.0) * 255.0).round() as u8;
                layer.pixels[pi + 3] = (da.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
        Some(rect)
    }

    fn covered_tiles(&self, dirty: DirtyRect) -> Vec<DirtyRect> {
        let tx0 = dirty.x / TILE_SIZE;
        let ty0 = dirty.y / TILE_SIZE;
        let tx1 = (dirty.x + dirty.width).min(self.width).saturating_sub(1) / TILE_SIZE;
        let ty1 = (dirty.y + dirty.height).min(self.height).saturating_sub(1) / TILE_SIZE;
        let mut out = Vec::new();
        for ty in ty0..=ty1 {
            let y = ty * TILE_SIZE;
            let h = TILE_SIZE.min(self.height - y);
            for tx in tx0..=tx1 {
                let x = tx * TILE_SIZE;
                let w = TILE_SIZE.min(self.width - x);
                out.push(DirtyRect {
                    x,
                    y,
                    width: w,
                    height: h,
                });
            }
        }
        out
    }

    fn snapshot_tiles(&self, layer_idx: usize, rects: &[DirtyRect]) -> Vec<TileBackup> {
        let stride = (self.width as usize) * 4;
        let src = &self.layers[layer_idx].pixels;
        rects
            .iter()
            .map(|r| {
                let row_bytes = (r.width as usize) * 4;
                let mut pixels = Vec::with_capacity(row_bytes * (r.height as usize));
                for row in 0..r.height {
                    let y = (r.y + row) as usize;
                    let s = y * stride + (r.x as usize) * 4;
                    pixels.extend_from_slice(&src[s..s + row_bytes]);
                }
                TileBackup {
                    x: r.x,
                    y: r.y,
                    width: r.width,
                    height: r.height,
                    pixels,
                }
            })
            .collect()
    }

    fn restore_tiles(&mut self, layer_idx: usize, backups: &[TileBackup]) {
        let stride = (self.width as usize) * 4;
        let dst = &mut self.layers[layer_idx].pixels;
        for b in backups {
            let row_bytes = (b.width as usize) * 4;
            for row in 0..b.height {
                let y = (b.y + row) as usize;
                let d = y * stride + (b.x as usize) * 4;
                let s = (row as usize) * row_bytes;
                dst[d..d + row_bytes].copy_from_slice(&b.pixels[s..s + row_bytes]);
            }
        }
    }
}
