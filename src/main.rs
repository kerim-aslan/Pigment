use pigment::{
    BlendMode, Brush, BrushTip, Color, Document, GpuContext, LayerBlendMode, StrokePoint,
};

fn main() -> Result<(), String> {
    let gpu = GpuContext::new()?;
    let info = gpu.adapter_info();
    println!("GPU: {} ({:?})", info.name, info.backend);

    // Layer 0: Warm paper background
    let mut doc = Document::new(&gpu, 1024, 1024, Color::rgb(0.96, 0.95, 0.92));

    // Layer 1: Blue wave stroke (soft round brush + stabilizer)
    let blue_layer = doc.add_layer(&gpu, "Blue Wave");
    let wave_brush = Brush {
        radius: 30.0,
        hardness: 0.45,
        spacing: 0.08,
        color: Color::rgba(0.11, 0.34, 0.72, 0.92),
        mode: BlendMode::Normal,
        ..Default::default()
    };
    let wave: Vec<StrokePoint> = (0..=80)
        .map(|i| {
            let t = i as f32 / 80.0;
            let x = 100.0 + t * 824.0;
            let y = 512.0 + (t * std::f32::consts::TAU * 1.5).sin() * 210.0;
            let pressure = 0.25 + 0.75 * (t * std::f32::consts::PI).sin();
            StrokePoint::new(x, y, pressure)
        })
        .collect();
    doc.draw_stroke_with_stabilizer(&gpu, wave_brush, &wave, 0.35)?;

    // Layer 2: Textured charcoal stroke with subtle scatter & size jitter
    let _charcoal_layer = doc.add_layer(&gpu, "Charcoal");
    let charcoal_tip = BrushTip::charcoal(64);
    let charcoal_brush = Brush {
        radius: 34.0,
        spacing: 0.14,
        color: Color::rgba(0.18, 0.16, 0.15, 0.65),
        scatter: 0.22,
        size_jitter: 0.28,
        ..Default::default()
    };
    doc.begin_stroke_with_tip(&gpu, charcoal_brush, 0.15, &charcoal_tip)?;
    for i in 0..=45 {
        let t = i as f32 / 45.0;
        let x = 140.0 + t * 740.0;
        let y = 830.0 + (t * std::f32::consts::PI).sin() * -40.0;
        let pressure = 0.55 + 0.45 * (t * std::f32::consts::PI).sin();
        doc.push_stroke_point(&gpu, StrokePoint::new(x, y, pressure))?;
    }
    doc.end_stroke(&gpu)?;

    // Layer 3: Calligraphy diagonal stroke in Multiply blend mode
    let red_layer = doc.add_layer(&gpu, "Red Multiply");
    doc.set_layer_blend_mode(red_layer, LayerBlendMode::Multiply)?;
    doc.set_layer_opacity(red_layer, 0.88)?;
    let nib_tip = BrushTip::calligraphy(48, 0.32);
    let accent_brush = Brush {
        radius: 30.0,
        spacing: 0.06,
        color: Color::rgba(0.92, 0.32, 0.24, 0.95),
        angle: -0.5,
        follow_direction: true,
        ..Default::default()
    };
    let diagonal: Vec<StrokePoint> = (0..=60)
        .map(|i| {
            let t = i as f32 / 60.0;
            let x = 180.0 + t * 664.0;
            let y = 820.0 - t * 620.0;
            let pressure = 0.45 + 0.55 * (1.0 - (2.0 * t - 1.0).abs());
            StrokePoint::new(x, y, pressure)
        })
        .collect();
    doc.begin_stroke_with_tip(&gpu, accent_brush, 0.2, &nib_tip)?;
    for pt in diagonal {
        doc.push_stroke_point(&gpu, pt)?;
    }
    doc.end_stroke(&gpu)?;

    // Erase ONLY on the Blue Wave layer
    doc.set_active_layer(blue_layer)?;
    let eraser = Brush {
        radius: 28.0,
        hardness: 0.6,
        spacing: 0.08,
        color: Color::rgba(0.0, 0.0, 0.0, 1.0),
        mode: BlendMode::Erase,
        ..Default::default()
    };
    doc.draw_stroke(
        &gpu,
        eraser,
        &[
            StrokePoint::new(400.0, 320.0, 0.9),
            StrokePoint::new(620.0, 520.0, 0.9),
        ],
    )?;

    // Turn on Alpha Lock on Blue Wave and paint a bright cyan highlight across its peak —
    // only existing blue pixels should change color; the transparent background stays untouched!
    doc.set_layer_alpha_lock(blue_layer, true)?;
    let highlight = Brush {
        radius: 120.0,
        hardness: 0.3,
        spacing: 0.15,
        color: Color::rgba(0.25, 0.85, 0.95, 0.72),
        mode: BlendMode::Normal,
        ..Default::default()
    };
    doc.draw_stroke(
        &gpu,
        highlight,
        &[StrokePoint::new(512.0, 290.0, 1.0)],
    )?;

    // Add a Clipping Mask layer directly above Blue Wave (index 2) — clip gold rim onto it!
    let clip_idx = doc.add_layer(&gpu, "Blue Clip Rim");
    doc.move_layer(clip_idx, blue_layer + 1)?;
    doc.set_layer_clipped(blue_layer + 1, true)?;
    let rim_brush = Brush {
        radius: 90.0,
        hardness: 0.5,
        spacing: 0.15,
        color: Color::rgba(0.98, 0.78, 0.18, 0.9),
        ..Default::default()
    };
    doc.draw_stroke(
        &gpu,
        rim_brush,
        &[StrokePoint::new(260.0, 690.0, 1.0)],
    )?;

    // Sample color at background corner and at the red/blue Multiply intersection
    let bg_sample = doc.pick_color(&gpu, 10, 10)?;
    let mix_sample = doc.pick_color(&gpu, 595, 425)?;
    println!("Picked bg: {:?}", bg_sample);
    println!("Picked mix: {:?}", mix_sample);
    println!(
        "History (GPU VRAM): undo={}, redo={}, memory={} KB",
        doc.history().undo_len(),
        doc.history().redo_len(),
        doc.history().memory_bytes() / 1024
    );

    let out_path = "output.png";
    doc.save_png(&gpu, out_path)?;
    doc.update_composite_texture(&gpu);
    println!("Saved {out_path} ({} layers)", doc.layer_count());

    // Save lossless multi-layer project file and reload it to verify round-trip persistence.
    let proj_path = "demo.pproj";
    pigment::save_project(&doc, &gpu, proj_path)?;
    let proj_size = std::fs::metadata(proj_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let reloaded = pigment::load_project(&gpu, proj_path)?;
    assert_eq!(reloaded.layer_count(), doc.layer_count());
    let sample_orig = doc.pick_color(&gpu, 595, 425)?;
    let sample_reload = reloaded.pick_color(&gpu, 595, 425)?;
    assert_eq!(sample_orig, sample_reload);
    println!(
        "Project round-trip OK: {proj_path} ({} KB, {} layers)",
        proj_size / 1024,
        reloaded.layer_count()
    );
    Ok(())
}
