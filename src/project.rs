use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor, Read, Write};
use std::path::Path;

use crate::document::Document;
use crate::gpu::GpuContext;
use crate::layer::LayerBlendMode;

const MAGIC: &[u8; 4] = b"PNT1";

fn write_u32<W: Write>(w: &mut W, v: u32) -> Result<(), String> {
    w.write_all(&v.to_le_bytes())
        .map_err(|e| format!("Project write failed: {e}"))
}

fn read_u32<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| format!("Project read failed: {e}"))?;
    Ok(u32::from_le_bytes(b))
}

fn encode_png_bytes(width: u32, height: u32, premul_rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| format!("Layer PNG header failed: {e}"))?;
        writer
            .write_image_data(premul_rgba)
            .map_err(|e| format!("Layer PNG encode failed: {e}"))?;
    }
    Ok(out)
}

fn decode_png_bytes(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("Layer PNG decode header failed: {e}"))?;
    let mut buf = vec![
        0u8;
        reader
            .output_buffer_size()
            .ok_or_else(|| "Layer PNG buffer size overflow".to_string())?
    ];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("Layer PNG decode frame failed: {e}"))?;
    buf.truncate(info.buffer_size());
    Ok((info.width, info.height, buf))
}

fn blend_mode_from_u32(v: u32) -> LayerBlendMode {
    match v {
        1 => LayerBlendMode::Multiply,
        2 => LayerBlendMode::Screen,
        3 => LayerBlendMode::Overlay,
        4 => LayerBlendMode::Add,
        _ => LayerBlendMode::Normal,
    }
}

/// Saves a `Document` (metadata + lossless PNG-compressed premultiplied RGBA8 layers).
pub fn save_project<P: AsRef<Path>>(
    doc: &Document,
    gpu: &GpuContext,
    path: P,
) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("Failed to create project file: {e}"))?;
    let mut w = BufWriter::new(file);

    w.write_all(MAGIC)
        .map_err(|e| format!("Project magic write failed: {e}"))?;
    write_u32(&mut w, doc.width())?;
    write_u32(&mut w, doc.height())?;
    write_u32(&mut w, doc.layer_count() as u32)?;
    write_u32(&mut w, doc.active_layer_index() as u32)?;

    for i in 0..doc.layer_count() {
        let layer = doc.layer(i).ok_or_else(|| "Missing layer".to_string())?;
        let name_bytes = layer.name.as_bytes();
        write_u32(&mut w, name_bytes.len() as u32)?;
        w.write_all(name_bytes)
            .map_err(|e| format!("Layer name write failed: {e}"))?;
        w.write_all(&[u8::from(layer.visible)])
            .map_err(|e| format!("Layer flag write failed: {e}"))?;
        w.write_all(&layer.opacity.to_le_bytes())
            .map_err(|e| format!("Layer opacity write failed: {e}"))?;
        write_u32(&mut w, layer.blend_mode as u32)?;
        w.write_all(&[u8::from(layer.alpha_lock), u8::from(layer.clipped)])
            .map_err(|e| format!("Layer masks write failed: {e}"))?;

        let raw = layer.surface.readback_rgba(gpu)?;
        let encoded = encode_png_bytes(doc.width(), doc.height(), &raw)?;
        write_u32(&mut w, encoded.len() as u32)?;
        w.write_all(&encoded)
            .map_err(|e| format!("Layer PNG bytes write failed: {e}"))?;
    }

    w.flush()
        .map_err(|e| format!("Project flush failed: {e}"))?;
    Ok(())
}

/// Loads a `Document` previously saved with `save_project`.
pub fn load_project<P: AsRef<Path>>(gpu: &GpuContext, path: P) -> Result<Document, String> {
    let file = File::open(path).map_err(|e| format!("Failed to open project file: {e}"))?;
    let mut r = BufReader::new(file);

    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)
        .map_err(|e| format!("Project magic read failed: {e}"))?;
    if &magic != MAGIC {
        return Err("Invalid project file magic".to_string());
    }

    let width = read_u32(&mut r)?;
    let height = read_u32(&mut r)?;
    let layer_count = read_u32(&mut r)? as usize;
    let active_layer = read_u32(&mut r)? as usize;
    if layer_count == 0 {
        return Err("Project has no layers".to_string());
    }

    let mut doc = Document::new(
        gpu,
        width,
        height,
        crate::brush::Color::rgba(0.0, 0.0, 0.0, 0.0),
    );

    for i in 0..layer_count {
        let name_len = read_u32(&mut r)? as usize;
        let mut name_buf = vec![0u8; name_len];
        r.read_exact(&mut name_buf)
            .map_err(|e| format!("Layer name read failed: {e}"))?;
        let name = String::from_utf8(name_buf).map_err(|e| format!("Invalid layer name: {e}"))?;

        let mut flags = [0u8; 1];
        r.read_exact(&mut flags)
            .map_err(|e| format!("Layer visible read failed: {e}"))?;
        let visible = flags[0] != 0;

        let mut op_buf = [0u8; 4];
        r.read_exact(&mut op_buf)
            .map_err(|e| format!("Layer opacity read failed: {e}"))?;
        let opacity = f32::from_le_bytes(op_buf);

        let blend_mode = blend_mode_from_u32(read_u32(&mut r)?);

        let mut mask_flags = [0u8; 2];
        r.read_exact(&mut mask_flags)
            .map_err(|e| format!("Layer flags read failed: {e}"))?;
        let alpha_lock = mask_flags[0] != 0;
        let clipped = mask_flags[1] != 0;

        let png_len = read_u32(&mut r)? as usize;
        let mut png_bytes = vec![0u8; png_len];
        r.read_exact(&mut png_bytes)
            .map_err(|e| format!("Layer PNG read failed: {e}"))?;
        let (pw, ph, pixels) = decode_png_bytes(&png_bytes)?;
        if pw != width || ph != height {
            return Err("Layer PNG dimensions do not match document".to_string());
        }

        let idx = if i == 0 { 0 } else { doc.add_layer(gpu, &name) };
        if let Some(layer) = doc.layer_mut(idx) {
            layer.name = name;
            layer.visible = visible;
            layer.opacity = opacity;
            layer.blend_mode = blend_mode;
            layer.alpha_lock = alpha_lock;
            layer.clipped = clipped;
            layer.surface.write_rect(
                gpu,
                crate::canvas::DirtyRect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                },
                &pixels,
            );
        }
    }

    doc.set_active_layer(active_layer.min(layer_count - 1))?;
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_png_bytes_roundtrip_lossless() {
        let pixels = vec![
            10, 20, 30, 255, 200, 100, 50, 128, 0, 0, 0, 0, 255, 255, 255, 255,
        ];
        let encoded = encode_png_bytes(2, 2, &pixels).unwrap();
        let (w, h, decoded) = decode_png_bytes(&encoded).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(decoded, pixels);
    }
}
