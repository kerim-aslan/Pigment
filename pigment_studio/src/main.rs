#![cfg_attr(windows, windows_subsystem = "windows")]

mod engine;

use engine::{BrushPresetKind, PaintDoc, Tool};
use tessera::prelude::*;

const TITLEBAR_H: f32 = 42.0;
const STATUSBAR_H: f32 = 28.0;
const TOOL_RAIL_W: f32 = 58.0;
const PANEL_W: f32 = 248.0;
const RESIZE_GRIP: f32 = 7.0;
const CAPTION_BTN_W: f32 = 44.0;

const CANVAS_W: u32 = 768;
const CANVAS_H: u32 = 512;

const SWATCHES: [u32; 12] = [
    0x1F2430, // ink charcoal
    0x4F5D75, // slate
    0xE05A47, // coral red
    0xF2994A, // warm amber
    0xF2C94C, // sunflower
    0x27AE60, // emerald
    0x2D9CDB, // sky blue
    0x2F55B5, // cobalt
    0x9B51E0, // violet
    0xDF6EA9, // rose
    0xA67C52, // sepia
    0xFAF8F3, // warm paper
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragTarget {
    None,
    Canvas,
    SizeSlider,
    HardnessSlider,
    OpacitySlider,
}

struct PaintStudioApp {
    doc: PaintDoc,
    canvas_tex: Option<TextureId>,
    tex_initialized: bool,
    theme_idx: usize,
    themes: [Theme; 3],
    window_size: Size,
    cursor: Point,
    modifiers: Modifiers,
    close_requested: bool,

    tool: Tool,
    brush_preset: BrushPresetKind,
    symmetry_x: bool,
    brush_color: [f32; 4],
    brush_size: f32,
    brush_hardness: f32,
    brush_opacity: f32,
    drag: DragTarget,

    status_msg: String,
    status_timer: f32,

    // Live performance telemetry
    fps_smooth: f32,
    frame_ms: f32,

    // Tessera physics animations
    active_tool_spring: Spring,
    tool_springs: [Spring; 4],
    header_springs: [Spring; 4],
    caption_springs: [Spring; 3],
    swatch_springs: [Spring; 12],
    layer_action_springs: [Spring; 3],
    preset_springs: [Spring; 6],
    sym_spring: Spring,
    toast_spring: Spring,
    pending_radial_origin: Option<Point>,
}

impl PaintStudioApp {
    fn new(sys: SystemAppearance) -> Self {
        let sys_pastel = Theme::from_system_color(sys.accent, sys.is_dark, true);
        let clay = Theme::pastel_clay();
        let dusk = Theme::pastel_lavender();
        Self {
            doc: PaintDoc::new(CANVAS_W, CANVAS_H),
            canvas_tex: None,
            tex_initialized: false,
            theme_idx: 1,
            themes: [sys_pastel, clay, dusk],
            window_size: Size::new(1180.0, 740.0),
            cursor: Point::new(-1000.0, -1000.0),
            modifiers: Modifiers::default(),
            close_requested: false,
            tool: Tool::Brush,
            brush_preset: BrushPresetKind::Ink,
            symmetry_x: false,
            brush_color: [0.18, 0.33, 0.71, 1.0],
            brush_size: 16.0,
            brush_hardness: 0.65,
            brush_opacity: 0.92,
            drag: DragTarget::None,
            status_msg: "Hazır — Çizmek için tuvale tıkla ve sürükle".to_string(),
            status_timer: 0.0,
            fps_smooth: 0.0,
            frame_ms: 0.0,
            active_tool_spring: Spring::new(0.0, SpringConfig::bouncy()),
            tool_springs: [Spring::new(0.0, SpringConfig::snappy()); 4],
            header_springs: [Spring::new(0.0, SpringConfig::snappy()); 4],
            caption_springs: [Spring::new(0.0, SpringConfig::snappy()); 3],
            swatch_springs: [Spring::new(0.0, SpringConfig::snappy()); 12],
            layer_action_springs: [Spring::new(0.0, SpringConfig::snappy()); 3],
            preset_springs: [Spring::new(0.0, SpringConfig::snappy()); 6],
            sym_spring: Spring::new(0.0, SpringConfig::snappy()),
            toast_spring: Spring::new(0.0, SpringConfig::gentle()),
            pending_radial_origin: None,
        }
    }

    fn theme(&self) -> Theme {
        self.themes[self.theme_idx]
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status_msg = msg.into();
        self.status_timer = 3.5;
    }

    fn caption_rects(size: Size) -> [Rect; 3] {
        let close = Rect::new(size.width - CAPTION_BTN_W, 0.0, CAPTION_BTN_W, TITLEBAR_H);
        let max = Rect::new(
            size.width - CAPTION_BTN_W * 2.0,
            0.0,
            CAPTION_BTN_W,
            TITLEBAR_H,
        );
        let min = Rect::new(
            size.width - CAPTION_BTN_W * 3.0,
            0.0,
            CAPTION_BTN_W,
            TITLEBAR_H,
        );
        [min, max, close]
    }

    fn header_action_rects(size: Size) -> [Rect; 4] {
        // Undo, Redo, Save, Theme
        let right = size.width - CAPTION_BTN_W * 3.0 - 16.0;
        let h = 26.0;
        let y = (TITLEBAR_H - h) * 0.5;
        let theme = Rect::new(right - 70.0, y, 70.0, h);
        let save = Rect::new(theme.x - 86.0, y, 78.0, h);
        let redo = Rect::new(save.x - 66.0, y, 58.0, h);
        let undo = Rect::new(redo.x - 66.0, y, 58.0, h);
        [undo, redo, save, theme]
    }

    fn tool_rects() -> [Rect; 4] {
        let mut out = [Rect::new(0.0, 0.0, 0.0, 0.0); 4];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = Rect::new(10.0, TITLEBAR_H + 14.0 + (i as f32) * 48.0, 38.0, 38.0);
        }
        out
    }

    fn symmetry_btn_rect() -> Rect {
        Rect::new(10.0, TITLEBAR_H + 14.0 + 4.0 * 48.0 + 12.0, 38.0, 38.0)
    }

    fn preset_rects(panel: Rect) -> [Rect; 6] {
        let cols = 3;
        let gap = 6.0;
        let inner_w = panel.width - 28.0;
        let bw = (inner_w - gap * (cols as f32 - 1.0)) / cols as f32;
        let bh = 26.0;
        let mut out = [Rect::new(0.0, 0.0, 0.0, 0.0); 6];
        for i in 0..6 {
            let r = i / cols;
            let c = i % cols;
            out[i] = Rect::new(
                panel.x + 14.0 + c as f32 * (bw + gap),
                panel.y + 132.0 + r as f32 * (bh + gap),
                bw,
                bh,
            );
        }
        out
    }

    fn canvas_rect(size: Size) -> Rect {
        let avail_x = TOOL_RAIL_W + 24.0;
        let avail_y = TITLEBAR_H + 20.0;
        let avail_w = (size.width - TOOL_RAIL_W - PANEL_W - 48.0).max(200.0);
        let avail_h = (size.height - TITLEBAR_H - STATUSBAR_H - 40.0).max(160.0);

        let scale = (avail_w / CANVAS_W as f32).min(avail_h / CANVAS_H as f32);
        let cw = CANVAS_W as f32 * scale;
        let ch = CANVAS_H as f32 * scale;
        Rect::new(
            avail_x + (avail_w - cw) * 0.5,
            avail_y + (avail_h - ch) * 0.5,
            cw,
            ch,
        )
    }

    fn panel_rect(size: Size) -> Rect {
        Rect::new(
            size.width - PANEL_W,
            TITLEBAR_H,
            PANEL_W,
            (size.height - TITLEBAR_H - STATUSBAR_H).max(200.0),
        )
    }

    fn swatch_rects(panel: Rect) -> [Rect; 12] {
        let cols = 6;
        let gap = 6.0;
        let inner_w = panel.width - 28.0;
        let sw = (inner_w - gap * (cols as f32 - 1.0)) / cols as f32;
        let mut out = [Rect::new(0.0, 0.0, 0.0, 0.0); 12];
        for i in 0..12 {
            let r = i / cols;
            let c = i % cols;
            out[i] = Rect::new(
                panel.x + 14.0 + c as f32 * (sw + gap),
                panel.y + 38.0 + r as f32 * (sw + gap),
                sw,
                sw,
            );
        }
        out
    }

    fn slider_rects(panel: Rect) -> [Rect; 3] {
        let x = panel.x + 14.0;
        let w = panel.width - 28.0;
        [
            Rect::new(x, panel.y + 220.0, w, 18.0),
            Rect::new(x, panel.y + 266.0, w, 18.0),
            Rect::new(x, panel.y + 312.0, w, 18.0),
        ]
    }

    fn layer_action_rects(panel: Rect) -> [Rect; 3] {
        let y = panel.y + 354.0;
        let x = panel.x + panel.width - 14.0;
        let clr = Rect::new(x - 48.0, y, 48.0, 22.0);
        let del = Rect::new(clr.x - 32.0, y, 26.0, 22.0);
        let add = Rect::new(del.x - 32.0, y, 26.0, 22.0);
        [add, del, clr]
    }

    fn layer_row_rect(panel: Rect, idx: usize) -> Rect {
        Rect::new(
            panel.x + 14.0,
            panel.y + 384.0 + idx as f32 * 38.0,
            panel.width - 28.0,
            32.0,
        )
    }

    fn to_canvas_pos(&self, pos: Point) -> (f32, f32) {
        let cr = Self::canvas_rect(self.window_size);
        let u = ((pos.x - cr.x) / cr.width).clamp(0.0, 1.0);
        let v = ((pos.y - cr.y) / cr.height).clamp(0.0, 1.0);
        (u * CANVAS_W as f32, v * CANVAS_H as f32)
    }

    fn update_slider(&mut self, target: DragTarget, x: f32) {
        let sliders = Self::slider_rects(Self::panel_rect(self.window_size));
        match target {
            DragTarget::SizeSlider => {
                let t = ((x - sliders[0].x) / sliders[0].width).clamp(0.0, 1.0);
                self.brush_size = 2.0 + t * 78.0;
            }
            DragTarget::HardnessSlider => {
                let t = ((x - sliders[1].x) / sliders[1].width).clamp(0.0, 1.0);
                self.brush_hardness = t;
            }
            DragTarget::OpacitySlider => {
                let t = ((x - sliders[2].x) / sliders[2].width).clamp(0.0, 1.0);
                self.brush_opacity = 0.05 + t * 0.95;
            }
            _ => {}
        }
    }

    fn active_rgba(&self) -> [f32; 4] {
        [
            self.brush_color[0],
            self.brush_color[1],
            self.brush_color[2],
            self.brush_opacity,
        ]
    }
}

impl TesseraApp for PaintStudioApp {
    fn init(&mut self, window: &WindowController, renderer: &mut Renderer) {
        self.canvas_tex = Some(renderer.create_texture(CANVAS_W, CANVAS_H, false));
        window.set_dark_mode(self.theme().is_dark);

        window.set_hit_test(|pos, size, is_maximized| {
            if !is_maximized {
                let left = pos.x < RESIZE_GRIP;
                let right = pos.x >= size.width - RESIZE_GRIP;
                let top = pos.y < RESIZE_GRIP;
                let bottom = pos.y >= size.height - RESIZE_GRIP;
                match (left, right, top, bottom) {
                    (true, _, true, _) => return HitTestRegion::ResizeNorthWest,
                    (_, true, true, _) => return HitTestRegion::ResizeNorthEast,
                    (true, _, _, true) => return HitTestRegion::ResizeSouthWest,
                    (_, true, _, true) => return HitTestRegion::ResizeSouthEast,
                    (true, _, _, _) => return HitTestRegion::ResizeWest,
                    (_, true, _, _) => return HitTestRegion::ResizeEast,
                    (_, _, true, _) => return HitTestRegion::ResizeNorth,
                    (_, _, _, true) => return HitTestRegion::ResizeSouth,
                    _ => {}
                }
            }

            if pos.y < TITLEBAR_H {
                for r in PaintStudioApp::caption_rects(size) {
                    if r.contains(pos) {
                        return HitTestRegion::Client;
                    }
                }
                for r in PaintStudioApp::header_action_rects(size) {
                    if r.contains(pos) {
                        return HitTestRegion::Client;
                    }
                }
                return HitTestRegion::Caption;
            }
            HitTestRegion::Client
        });
    }

    fn on_modifiers(&mut self, modifiers: Modifiers, _window: &WindowController) {
        self.modifiers = modifiers;
    }

    fn on_key(&mut self, key: Key, state: KeyState, _window: &WindowController) {
        if state != KeyState::Pressed {
            return;
        }
        match key {
            Key::Escape => self.close_requested = true,
            Key::Character(ref s) if self.modifiers.ctrl && s.eq_ignore_ascii_case("z") => {
                if self.doc.undo() {
                    self.set_status("Geri alındı");
                }
            }
            Key::Character(ref s) if self.modifiers.ctrl && s.eq_ignore_ascii_case("y") => {
                if self.doc.redo() {
                    self.set_status("Yinelendi");
                }
            }
            Key::Character(ref s) if self.modifiers.ctrl && s.eq_ignore_ascii_case("s") => {
                match self.doc.save_png("artwork.png") {
                    Ok(()) => self.set_status("artwork.png kaydedildi!"),
                    Err(e) => self.set_status(e),
                }
            }
            Key::Character(ref s) if s.eq_ignore_ascii_case("b") => self.tool = Tool::Brush,
            Key::Character(ref s) if s.eq_ignore_ascii_case("e") => self.tool = Tool::Eraser,
            Key::Character(ref s) if s.eq_ignore_ascii_case("g") => self.tool = Tool::Bucket,
            Key::Character(ref s) if s.eq_ignore_ascii_case("i") => self.tool = Tool::Picker,
            Key::Character(ref s) if s.eq_ignore_ascii_case("m") => {
                self.symmetry_x = !self.symmetry_x;
                self.set_status(if self.symmetry_x {
                    "Ayna Simetri X: Açık"
                } else {
                    "Ayna Simetri X: Kapalı"
                });
            }
            Key::Character(ref s) if s == "[" => {
                self.brush_size = (self.brush_size - 4.0).max(2.0);
            }
            Key::Character(ref s) if s == "]" => {
                self.brush_size = (self.brush_size + 4.0).min(80.0);
            }
            _ => {}
        }
    }

    fn on_pointer(&mut self, event: PointerEvent, window: &WindowController) {
        match event {
            PointerEvent::Moved(pos) => {
                self.cursor = pos;
                match self.drag {
                    DragTarget::Canvas => {
                        let (cx, cy) = self.to_canvas_pos(pos);
                        let erase = self.tool == Tool::Eraser;
                        self.doc.push_stroke(
                            cx,
                            cy,
                            self.brush_size,
                            self.brush_hardness,
                            self.active_rgba(),
                            erase,
                            self.brush_preset,
                            self.symmetry_x,
                        );
                    }
                    DragTarget::SizeSlider
                    | DragTarget::HardnessSlider
                    | DragTarget::OpacitySlider => {
                        self.update_slider(self.drag, pos.x);
                    }
                    DragTarget::None => {}
                }
            }
            PointerEvent::Released {
                button: MouseButton::Left,
                ..
            } => {
                if self.drag == DragTarget::Canvas {
                    self.doc.end_stroke();
                }
                self.drag = DragTarget::None;
            }
            PointerEvent::Pressed {
                button: MouseButton::Left,
                position,
            } => {
                self.cursor = position;
                let size = self.window_size;

                // Caption buttons
                let [min_r, max_r, close_r] = Self::caption_rects(size);
                if min_r.contains(position) {
                    window.minimize();
                    return;
                }
                if max_r.contains(position) {
                    window.toggle_maximize();
                    return;
                }
                if close_r.contains(position) {
                    self.close_requested = true;
                    return;
                }

                // Header actions
                let [undo_r, redo_r, save_r, theme_r] = Self::header_action_rects(size);
                if undo_r.contains(position) {
                    if self.doc.undo() {
                        self.set_status("Geri alındı");
                    }
                    return;
                }
                if redo_r.contains(position) {
                    if self.doc.redo() {
                        self.set_status("Yinelendi");
                    }
                    return;
                }
                if save_r.contains(position) {
                    match self.doc.save_png("artwork.png") {
                        Ok(()) => self.set_status("artwork.png kaydedildi!"),
                        Err(e) => self.set_status(e),
                    }
                    return;
                }
                if theme_r.contains(position) {
                    self.pending_radial_origin = Some(position);
                    self.theme_idx = (self.theme_idx + 1) % self.themes.len();
                    window.set_dark_mode(self.theme().is_dark);
                    return;
                }

                // Tool rail
                let tools = [Tool::Brush, Tool::Eraser, Tool::Bucket, Tool::Picker];
                for (i, r) in Self::tool_rects().iter().enumerate() {
                    if r.contains(position) {
                        self.tool = tools[i];
                        self.set_status(format!("Araç: {}", self.tool.label()));
                        return;
                    }
                }
                if Self::symmetry_btn_rect().contains(position) {
                    self.symmetry_x = !self.symmetry_x;
                    self.set_status(if self.symmetry_x {
                        "Ayna Simetri X: Açık"
                    } else {
                        "Ayna Simetri X: Kapalı"
                    });
                    return;
                }

                // Canvas interaction
                let cr = Self::canvas_rect(size);
                if cr.contains(position) {
                    let (cx, cy) = self.to_canvas_pos(position);
                    match self.tool {
                        Tool::Brush | Tool::Eraser => {
                            let erase = self.tool == Tool::Eraser;
                            self.doc.begin_stroke(
                                cx,
                                cy,
                                self.brush_size,
                                self.brush_hardness,
                                self.active_rgba(),
                                erase,
                                self.brush_preset,
                                self.symmetry_x,
                            );
                            self.drag = DragTarget::Canvas;
                        }
                        Tool::Bucket => {
                            self.doc
                                .flood_fill(cx as u32, cy as u32, self.active_rgba(), 18);
                            self.set_status("Boya kovası uygulandı");
                        }
                        Tool::Picker => {
                            self.brush_color = self.doc.pick_color(cx as u32, cy as u32);
                            self.tool = Tool::Brush;
                            self.set_status("Renk seçildi — Fırçaya geçildi");
                        }
                    }
                    return;
                }

                // Right panel
                let panel = Self::panel_rect(size);
                for (i, r) in Self::swatch_rects(panel).iter().enumerate() {
                    if r.contains(position) {
                        let c = Color::hex(SWATCHES[i]);
                        self.brush_color = [c.r, c.g, c.b, 1.0];
                        return;
                    }
                }

                for (i, r) in Self::preset_rects(panel).iter().enumerate() {
                    if r.contains(position) {
                        let kind = BrushPresetKind::ALL[i];
                        self.brush_preset = kind;
                        let (sz, hd, op) = kind.defaults();
                        self.brush_size = sz;
                        self.brush_hardness = hd;
                        self.brush_opacity = op;
                        self.tool = Tool::Brush;
                        self.set_status(format!("Fırça: {}", kind.label()));
                        return;
                    }
                }

                let sliders = Self::slider_rects(panel);
                if sliders[0].contains(position) {
                    self.drag = DragTarget::SizeSlider;
                    self.update_slider(self.drag, position.x);
                    return;
                }
                if sliders[1].contains(position) {
                    self.drag = DragTarget::HardnessSlider;
                    self.update_slider(self.drag, position.x);
                    return;
                }
                if sliders[2].contains(position) {
                    self.drag = DragTarget::OpacitySlider;
                    self.update_slider(self.drag, position.x);
                    return;
                }

                let [add_r, del_r, clr_r] = Self::layer_action_rects(panel);
                if add_r.contains(position) {
                    self.doc.add_layer();
                    self.set_status("Yeni katman eklendi");
                    return;
                }
                if del_r.contains(position) {
                    self.doc.remove_active_layer();
                    self.set_status("Aktif katman silindi");
                    return;
                }
                if clr_r.contains(position) {
                    self.doc.clear_active_layer();
                    self.set_status("Aktif katman temizlendi");
                    return;
                }

                let count = self.doc.layers.len();
                for row in 0..count {
                    let layer_idx = count - 1 - row;
                    let rr = Self::layer_row_rect(panel, row);
                    if !rr.contains(position) {
                        continue;
                    }
                    let vis_btn = Rect::new(rr.x + 6.0, rr.y + 5.0, 22.0, 22.0);
                    let lock_btn = Rect::new(rr.right() - 28.0, rr.y + 5.0, 22.0, 22.0);
                    if vis_btn.contains(position) {
                        self.doc.toggle_layer_visibility(layer_idx);
                    } else if lock_btn.contains(position) {
                        self.doc.layers[layer_idx].alpha_lock =
                            !self.doc.layers[layer_idx].alpha_lock;
                        let st = if self.doc.layers[layer_idx].alpha_lock {
                            "açık"
                        } else {
                            "kapalı"
                        };
                        self.set_status(format!("Alpha Lock {st}"));
                    } else {
                        self.doc.active_layer = layer_idx;
                    }
                    return;
                }
            }
            _ => {}
        }
    }

    fn update(&mut self, ctx: &mut FrameContext<'_>) -> bool {
        self.window_size = ctx.size;
        if ctx.dt > 0.0001 {
            let inst_ms = ctx.dt * 1000.0;
            if self.frame_ms <= 0.1 {
                self.frame_ms = inst_ms;
            } else {
                self.frame_ms = self.frame_ms * 0.88 + inst_ms * 0.12;
            }
            self.fps_smooth = 1000.0 / self.frame_ms.max(0.1);
        }
        if self.close_requested {
            ctx.should_close = true;
            return false;
        }
        if let Some(origin) = self.pending_radial_origin.take() {
            ctx.start_radial_transition(origin);
        }
        if self.status_timer > 0.0 {
            self.status_timer = (self.status_timer - ctx.dt).max(0.0);
        }

        let dt = ctx.dt;
        let is_moving = |s: &Spring| (s.value - s.target).abs() > 0.002 || s.velocity.abs() > 0.005;
        let mut animating = false;

        // Sliding active tool indicator spring
        let tool_idx = match self.tool {
            Tool::Brush => 0.0,
            Tool::Eraser => 1.0,
            Tool::Bucket => 2.0,
            Tool::Picker => 3.0,
        };
        self.active_tool_spring.set_target(tool_idx);
        self.active_tool_spring.step(dt);
        animating |= is_moving(&self.active_tool_spring);

        // Hover springs: tools
        for (i, r) in Self::tool_rects().iter().enumerate() {
            self.tool_springs[i].set_target(if r.contains(ctx.cursor) { 1.0 } else { 0.0 });
            self.tool_springs[i].step(dt);
            animating |= is_moving(&self.tool_springs[i]);
        }

        // Hover springs: header actions
        for (i, r) in Self::header_action_rects(ctx.size).iter().enumerate() {
            self.header_springs[i].set_target(if r.contains(ctx.cursor) { 1.0 } else { 0.0 });
            self.header_springs[i].step(dt);
            animating |= is_moving(&self.header_springs[i]);
        }

        // Hover springs: caption buttons
        for (i, r) in Self::caption_rects(ctx.size).iter().enumerate() {
            self.caption_springs[i].set_target(if r.contains(ctx.cursor) { 1.0 } else { 0.0 });
            self.caption_springs[i].step(dt);
            animating |= is_moving(&self.caption_springs[i]);
        }

        // Hover springs: color swatches
        let panel = Self::panel_rect(ctx.size);
        for (i, r) in Self::swatch_rects(panel).iter().enumerate() {
            self.swatch_springs[i].set_target(if r.contains(ctx.cursor) { 1.0 } else { 0.0 });
            self.swatch_springs[i].step(dt);
            animating |= is_moving(&self.swatch_springs[i]);
        }

        // Hover springs: layer action buttons
        for (i, r) in Self::layer_action_rects(panel).iter().enumerate() {
            self.layer_action_springs[i].set_target(if r.contains(ctx.cursor) { 1.0 } else { 0.0 });
            self.layer_action_springs[i].step(dt);
            animating |= is_moving(&self.layer_action_springs[i]);
        }

        // Hover springs: brush preset buttons
        for (i, r) in Self::preset_rects(panel).iter().enumerate() {
            self.preset_springs[i].set_target(if r.contains(ctx.cursor) { 1.0 } else { 0.0 });
            self.preset_springs[i].step(dt);
            animating |= is_moving(&self.preset_springs[i]);
        }

        // Hover spring: symmetry toggle
        self.sym_spring
            .set_target(if Self::symmetry_btn_rect().contains(ctx.cursor) {
                1.0
            } else {
                0.0
            });
        self.sym_spring.step(dt);
        animating |= is_moving(&self.sym_spring);

        // Status toast spring
        self.toast_spring
            .set_target(if self.status_timer > 0.0 { 1.0 } else { 0.0 });
        self.toast_spring.step(dt);
        animating |= is_moving(&self.toast_spring);

        self.doc.dirty || self.drag == DragTarget::Canvas || animating
    }

    fn pre_render(&mut self, _ctx: &FrameContext<'_>, renderer: &mut Renderer) {
        if let Some(tex_id) = self.canvas_tex {
            if !self.tex_initialized {
                renderer.update_texture(tex_id, CANVAS_W, CANVAS_H, &self.doc.composite);
                self.tex_initialized = true;
                self.doc.dirty = false;
            } else if self.doc.dirty {
                if let Some(rect) = self.doc.recomposite() {
                    if rect.width == CANVAS_W && rect.height == CANVAS_H {
                        renderer.update_texture(tex_id, CANVAS_W, CANVAS_H, &self.doc.composite);
                    } else {
                        let patch = self.doc.extract_composite_rect(rect);
                        renderer.update_texture_region(
                            tex_id,
                            rect.x,
                            rect.y,
                            rect.width,
                            rect.height,
                            &patch,
                        );
                    }
                }
            }
        }
    }

    fn render(&mut self, ctx: &FrameContext<'_>, painter: &mut Painter<'_>) {
        let theme = self.theme();
        let p = theme.palette;
        let size = ctx.size;

        painter.clear(p.bg_base);

        // --- Titlebar ---
        painter
            .quad(Rect::new(0.0, 0.0, size.width, TITLEBAR_H))
            .fill(theme.surface_low())
            .draw();
        painter.fill_rounded(
            Rect::new(0.0, TITLEBAR_H - 1.0, size.width, 1.0),
            0.0,
            p.border_subtle,
        );

        // Brand mark
        painter.fill_rounded(Rect::new(14.0, 12.0, 8.0, 8.0), 2.0, p.accent);
        painter.fill_rounded(
            Rect::new(24.0, 12.0, 8.0, 8.0),
            2.0,
            p.accent_secondary,
        );
        painter.fill_rounded(
            Rect::new(14.0, 22.0, 8.0, 8.0),
            2.0,
            p.accent.with_alpha(0.5),
        );
        painter.fill_rounded(Rect::new(24.0, 22.0, 8.0, 8.0), 2.0, p.accent);
        painter.text_left_center(
            "Pigment Studio",
            Rect::new(42.0, 0.0, 165.0, TITLEBAR_H),
            13.0,
            p.text_primary,
            FontKind::Bold,
        );

        // Live FPS + frame time + dirty-rect recomposite time pill
        let fps_r = Rect::new(208.0, 9.0, 198.0, 24.0);
        painter
            .quad(fps_r)
            .fill(p.bg_elevated)
            .border(1.0, p.border_subtle)
            .radius(6.0)
            .draw();
        let fps_color = if self.fps_smooth >= 55.0 {
            p.accent
        } else {
            p.danger
        };
        painter.text_centered(
            &format!(
                "{:.0} FPS  ·  {:.1} ms  ·  Tuval {:.2} ms",
                self.fps_smooth, self.frame_ms, self.doc.last_recomposite_ms
            ),
            fps_r,
            10.8,
            fps_color,
            FontKind::Bold,
        );

        // Header action buttons (with spring hover lift)
        let actions = [
            ("Geri", self.doc.undo_len() > 0),
            ("İleri", self.doc.redo_len() > 0),
            ("PNG Kaydet", true),
            ("Tema", true),
        ];
        for (i, base_r) in Self::header_action_rects(size).iter().enumerate() {
            let (lbl, enabled) = actions[i];
            let h = self.header_springs[i].value.clamp(0.0, 1.0);
            let r = base_r.translate(0.0, -h * 1.2);
            let bg = if i == 2 {
                p.accent.with_alpha(0.86 + 0.14 * h)
            } else if enabled {
                p.bg_elevated.lerp(p.bg_hover, h)
            } else {
                p.bg_elevated
            };
            let fg = if i == 2 {
                Color::WHITE
            } else if enabled {
                p.text_primary
            } else {
                p.text_secondary.with_alpha(0.45)
            };
            painter
                .quad(r)
                .fill(bg)
                .border(1.0, p.border_subtle.lerp(p.accent, h * 0.55))
                .radius(6.0)
                .draw();
            painter.text_centered(lbl, r, 11.5, fg, FontKind::Bold);
        }

        // Caption buttons (with spring hover fade)
        let [min_r, max_r, close_r] = Self::caption_rects(size);
        for (idx, r) in [min_r, max_r, close_r].iter().enumerate() {
            let h = self.caption_springs[idx].value.clamp(0.0, 1.0);
            if h > 0.01 {
                let c = if idx == 2 {
                    p.danger.with_alpha(0.92 * h)
                } else {
                    p.bg_hover.with_alpha(h)
                };
                painter.fill_rounded(r.inset(4.0), 6.0, c);
            }
            let fg = if idx == 2 {
                p.text_primary.lerp(Color::WHITE, h)
            } else {
                p.text_primary
            };
            match idx {
                0 => {
                    painter.fill_rounded(
                        Rect::new(r.center().x - 5.5, r.center().y, 11.0, 1.8),
                        1.0,
                        fg,
                    );
                }
                1 => {
                    painter.stroke_rounded(
                        Rect::new(r.center().x - 5.0, r.center().y - 5.0, 10.0, 10.0),
                        2.0,
                        Border::new(1.5, fg),
                    );
                }
                _ => {
                    painter.line(
                        Point::new(r.center().x - 4.5, r.center().y - 4.5),
                        Point::new(r.center().x + 4.5, r.center().y + 4.5),
                        1.6,
                        fg,
                    );
                    painter.line(
                        Point::new(r.center().x + 4.5, r.center().y - 4.5),
                        Point::new(r.center().x - 4.5, r.center().y + 4.5),
                        1.6,
                        fg,
                    );
                }
            }
        }

        // --- Left Tool Rail ---
        let rail = Rect::new(0.0, TITLEBAR_H, TOOL_RAIL_W, size.height - TITLEBAR_H - STATUSBAR_H);
        painter.quad(rail).fill(theme.surface_low()).draw();
        painter.fill_rounded(
            Rect::new(TOOL_RAIL_W - 1.0, TITLEBAR_H, 1.0, rail.height),
            0.0,
            p.border_subtle,
        );

        let tools = [Tool::Brush, Tool::Eraser, Tool::Bucket, Tool::Picker];
        // Sliding bouncy spring pill behind the active tool
        let pill_y = TITLEBAR_H + 14.0 + self.active_tool_spring.value * 48.0;
        let pill_r = Rect::new(10.0, pill_y, 38.0, 38.0);
        painter.shadow(
            pill_r,
            8.0,
            Shadow::elevation(8.0, 2.0, p.accent.with_alpha(0.28)),
        );
        painter
            .quad(pill_r)
            .fill(p.accent)
            .radius(8.0)
            .draw();

        for (i, r) in Self::tool_rects().iter().enumerate() {
            let active = self.tool == tools[i];
            let h = self.tool_springs[i].value.clamp(0.0, 1.0);
            if !active {
                painter
                    .quad(*r)
                    .fill(p.bg_elevated.lerp(p.bg_hover, h))
                    .border(1.0, p.border_subtle.lerp(p.accent, h * 0.5))
                    .radius(8.0)
                    .draw();
            }
            let draw_r = r.translate(0.0, -h * 1.0);
            painter.text_centered(
                tools[i].short(),
                draw_r,
                13.0,
                if active { Color::WHITE } else { p.text_primary },
                FontKind::Bold,
            );
        }

        // Symmetry X toggle button ("M")
        let sym_r = Self::symmetry_btn_rect();
        let sym_h = self.sym_spring.value.clamp(0.0, 1.0);
        painter
            .quad(sym_r.translate(0.0, -sym_h * 1.0))
            .fill(if self.symmetry_x {
                p.accent_secondary
            } else {
                p.bg_elevated.lerp(p.bg_hover, sym_h)
            })
            .border(
                1.0,
                if self.symmetry_x {
                    p.accent_secondary
                } else {
                    p.border_subtle.lerp(p.accent, sym_h * 0.5)
                },
            )
            .radius(8.0)
            .draw();
        painter.text_centered(
            "M",
            sym_r.translate(0.0, -sym_h * 1.0),
            12.0,
            if self.symmetry_x {
                Color::WHITE
            } else {
                p.text_primary
            },
            FontKind::Bold,
        );

        // Active color chip at bottom of rail
        let chip = Rect::new(13.0, rail.bottom() - 44.0, 32.0, 32.0);
        let cur_col = Color::rgba(
            self.brush_color[0],
            self.brush_color[1],
            self.brush_color[2],
            1.0,
        );
        painter
            .quad(chip)
            .fill(cur_col)
            .border(2.0, p.bg_elevated)
            .radius(8.0)
            .draw();
        painter.stroke_rounded(chip, 8.0, Border::new(1.0, p.border_strong));

        // --- Canvas Viewport ---
        let cr = Self::canvas_rect(size);
        painter.shadow(
            cr,
            8.0,
            Shadow::elevation(
                18.0,
                6.0,
                Color::BLACK.with_alpha(if theme.is_dark { 0.35 } else { 0.14 }),
            ),
        );
        if let Some(tex_id) = self.canvas_tex {
            painter.texture(tex_id, cr, 6.0, Color::WHITE);
        }
        if self.symmetry_x {
            let mid_x = cr.x + cr.width * 0.5;
            painter.line(
                Point::new(mid_x, cr.y),
                Point::new(mid_x, cr.bottom()),
                1.2,
                p.accent_secondary.with_alpha(0.65),
            );
        }
        painter.stroke_rounded(cr, 6.0, Border::new(1.0, p.border_strong));

        // Live brush cursor ring
        if cr.contains(ctx.cursor) && (self.tool == Tool::Brush || self.tool == Tool::Eraser) {
            let scale = cr.width / CANVAS_W as f32;
            let rad = self.brush_size * scale;
            painter.stroke_rounded(
                Rect::new(ctx.cursor.x - rad, ctx.cursor.y - rad, rad * 2.0, rad * 2.0),
                rad,
                Border::new(1.2, Color::BLACK.with_alpha(0.55)),
            );
        }

        // --- Right Inspector Panel ---
        let panel = Self::panel_rect(size);
        painter.quad(panel).fill(theme.surface_low()).draw();
        painter.fill_rounded(
            Rect::new(panel.x, TITLEBAR_H, 1.0, panel.height),
            0.0,
            p.border_subtle,
        );

        painter.text_left_center(
            "Renk Paleti",
            Rect::new(panel.x + 14.0, panel.y + 12.0, panel.width - 28.0, 20.0),
            12.0,
            p.text_primary,
            FontKind::Bold,
        );
        for (i, base_r) in Self::swatch_rects(panel).iter().enumerate() {
            let c = Color::hex(SWATCHES[i]);
            let selected = (c.r - self.brush_color[0]).abs() < 0.03
                && (c.g - self.brush_color[1]).abs() < 0.03
                && (c.b - self.brush_color[2]).abs() < 0.03;
            let h = self.swatch_springs[i].value.clamp(0.0, 1.0);
            let r = base_r.inflate(h * 1.8).translate(0.0, -h * 1.2);
            painter
                .quad(r)
                .fill(c)
                .border(
                    if selected { 2.2 } else { 1.0 + h * 0.6 },
                    if selected {
                        p.accent
                    } else {
                        p.border_subtle.lerp(p.accent, h * 0.6)
                    },
                )
                .radius(6.0)
                .draw();
        }

        // Brush presets grid
        painter.text_left_center(
            "Fırçalar",
            Rect::new(panel.x + 14.0, panel.y + 108.0, panel.width - 28.0, 20.0),
            12.0,
            p.text_primary,
            FontKind::Bold,
        );
        for (i, base_r) in Self::preset_rects(panel).iter().enumerate() {
            let kind = BrushPresetKind::ALL[i];
            let active = self.tool == Tool::Brush && self.brush_preset == kind;
            let h = self.preset_springs[i].value.clamp(0.0, 1.0);
            let r = base_r.translate(0.0, -h * 1.0);
            painter
                .quad(r)
                .fill(if active {
                    p.accent
                } else {
                    p.bg_elevated.lerp(p.bg_hover, h)
                })
                .border(
                    1.0,
                    if active {
                        p.accent
                    } else {
                        p.border_subtle.lerp(p.accent, h * 0.5)
                    },
                )
                .radius(6.0)
                .draw();
            painter.text_centered(
                kind.label(),
                r,
                10.5,
                if active { Color::WHITE } else { p.text_primary },
                FontKind::Bold,
            );
        }

        // Sliders
        let slider_meta = [
            (
                format!("Boyut: {:.0} px", self.brush_size),
                (self.brush_size - 2.0) / 78.0,
            ),
            (
                format!("Sertlik: {:.0}%", self.brush_hardness * 100.0),
                self.brush_hardness,
            ),
            (
                format!("Opaklık: {:.0}%", self.brush_opacity * 100.0),
                (self.brush_opacity - 0.05) / 0.95,
            ),
        ];
        for (i, sr) in Self::slider_rects(panel).iter().enumerate() {
            let (lbl, t) = &slider_meta[i];
            painter.text_left_center(
                lbl,
                Rect::new(sr.x, sr.y - 20.0, sr.width, 16.0),
                11.5,
                p.text_secondary,
                FontKind::Regular,
            );
            let track = Rect::new(sr.x, sr.y + 6.0, sr.width, 6.0);
            painter.fill_rounded(track, 3.0, p.bg_elevated);
            painter.fill_rounded(
                Rect::new(track.x, track.y, track.width * t.clamp(0.0, 1.0), 6.0),
                3.0,
                p.accent,
            );
            let kx = track.x + track.width * t.clamp(0.0, 1.0);
            painter
                .quad(Rect::new(kx - 7.0, sr.y + 2.0, 14.0, 14.0))
                .fill(Color::WHITE)
                .border(1.8, p.accent)
                .radius(7.0)
                .draw();
        }

        // Layers header & action buttons
        painter.text_left_center(
            "Katmanlar",
            Rect::new(panel.x + 14.0, panel.y + 354.0, 90.0, 22.0),
            12.0,
            p.text_primary,
            FontKind::Bold,
        );
        for (i, base_r) in Self::layer_action_rects(panel).iter().enumerate() {
            let lbl = match i {
                0 => "+",
                1 => "-",
                _ => "Temiz",
            };
            let h = self.layer_action_springs[i].value.clamp(0.0, 1.0);
            let r = base_r.translate(0.0, -h * 1.0);
            painter
                .quad(r)
                .fill(p.bg_elevated.lerp(p.bg_hover, h))
                .border(1.0, p.border_subtle.lerp(p.accent, h * 0.5))
                .radius(5.0)
                .draw();
            painter.text_centered(lbl, r, 11.0, p.text_primary, FontKind::Bold);
        }

        let count = self.doc.layers.len();
        for row in 0..count {
            let layer_idx = count - 1 - row;
            let layer = &self.doc.layers[layer_idx];
            let rr = Self::layer_row_rect(panel, row);
            if rr.bottom() > panel.bottom() - 8.0 {
                break;
            }
            let active = layer_idx == self.doc.active_layer;
            painter
                .quad(rr)
                .fill(if active {
                    theme.primary_container()
                } else {
                    p.bg_elevated
                })
                .border(1.0, if active { p.accent } else { p.border_subtle })
                .radius(7.0)
                .draw();

            // Visibility dot
            let vis_r = Rect::new(rr.x + 6.0, rr.y + 5.0, 22.0, 22.0);
            painter.fill_rounded(
                vis_r.inset(4.0),
                6.0,
                if layer.visible {
                    p.accent
                } else {
                    p.border_strong.with_alpha(0.45)
                },
            );

            painter.text_left_center(
                &layer.name,
                Rect::new(rr.x + 34.0, rr.y, rr.width - 68.0, rr.height),
                11.8,
                if active {
                    theme.on_primary_container()
                } else {
                    p.text_primary
                },
                if active {
                    FontKind::Bold
                } else {
                    FontKind::Regular
                },
            );

            // Alpha Lock badge ("A")
            let lock_r = Rect::new(rr.right() - 28.0, rr.y + 5.0, 22.0, 22.0);
            painter
                .quad(lock_r)
                .fill(if layer.alpha_lock {
                    p.accent_secondary
                } else {
                    p.bg_base
                })
                .border(1.0, p.border_subtle)
                .radius(5.0)
                .draw();
            painter.text_centered(
                "A",
                lock_r,
                10.5,
                if layer.alpha_lock {
                    Color::WHITE
                } else {
                    p.text_secondary
                },
                FontKind::Bold,
            );
        }

        // Smooth spring toast pill above the bottom-left of the canvas
        let ta = self.toast_spring.value.clamp(0.0, 1.0);
        if ta > 0.02 {
            let tw = 270.0;
            let th = 32.0;
            let tx = TOOL_RAIL_W + 24.0;
            let ty = size.height - STATUSBAR_H - th - 12.0 + (1.0 - ta) * 14.0;
            let tr = Rect::new(tx, ty, tw, th);
            painter.shadow(
                tr,
                8.0,
                Shadow::elevation(12.0 * ta, 4.0, Color::BLACK.with_alpha(0.18 * ta)),
            );
            painter
                .quad(tr)
                .fill(p.bg_elevated.with_alpha(ta))
                .border(1.0, p.accent.with_alpha(0.65 * ta))
                .radius(8.0)
                .draw();
            painter.text_left_center(
                &self.status_msg,
                Rect::new(tr.x + 12.0, tr.y, tr.width - 24.0, tr.height),
                11.2,
                p.text_primary.with_alpha(ta),
                FontKind::Bold,
            );
        }

        // --- Bottom Status Bar ---
        let status_r = Rect::new(0.0, size.height - STATUSBAR_H, size.width, STATUSBAR_H);
        painter.quad(status_r).fill(theme.surface_low()).draw();
        painter.fill_rounded(
            Rect::new(0.0, status_r.y, size.width, 1.0),
            0.0,
            p.border_subtle,
        );
        let msg = if self.status_timer > 0.0 {
            self.status_msg.clone()
        } else {
            format!(
                "{}  ·  Tuval {}×{}  ·  Katman: {}  ·  Undo: {}  Redo: {}",
                self.tool.label(),
                CANVAS_W,
                CANVAS_H,
                self.doc.layers[self.doc.active_layer].name,
                self.doc.undo_len(),
                self.doc.redo_len()
            )
        };
        painter.text_left_center(
            &msg,
            Rect::new(14.0, status_r.y, size.width - 28.0, STATUSBAR_H),
            11.0,
            p.text_secondary,
            FontKind::Regular,
        );
    }
}

fn main() {
    let sys = query_system_appearance();
    let config = WindowConfig {
        title: "Pigment Studio".to_string(),
        size: Size::new(1180.0, 740.0),
        min_size: Some(Size::new(900.0, 580.0)),
        chrome: ChromeMode::RawFrameless,
        corners: WindowCorners::Round,
        ..Default::default()
    };
    tessera::run(config, PaintStudioApp::new(sys));
}
