use std::collections::HashSet;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::brush::{BlendMode, Brush, BrushDab, BrushTip, Color, StrokeBuilder, StrokePoint};
use crate::canvas::{Canvas, DirtyRect, StrokeMaskSurface};
use crate::gpu::GpuContext;
use crate::history::{GpuTileBackup, History, HistoryEntry, covered_tiles};
use crate::layer::{Layer, LayerBlendMode};
use crate::selection::{Selection, flood_fill_rgba8};

/// GPU layout matching `struct CompositeParams` in `src/shaders/composite.wgsl` (48 bytes).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CompositeParams {
    canvas_width: u32,
    canvas_height: u32,
    origin_x: u32,
    origin_y: u32,
    rect_width: u32,
    rect_height: u32,
    opacity: f32,
    blend_mode: u32,
    clip_enabled: u32,
    _pad: [u32; 3],
}

struct ActiveStroke {
    layer_index: usize,
    builder: StrokeBuilder,
    stroke_color: Color,
    stroke_mode: u32,
    use_stroke_mask: bool,
    mask_surface: Option<StrokeMaskSurface>,
    symmetry_x: bool,
    symmetry_y: bool,
    tip_buffer: Option<wgpu::Buffer>,
    dirty_rect: Option<DirtyRect>,
    backed_up_tiles: HashSet<(u32, u32)>,
    saved_tile_rects: Vec<DirtyRect>,
    before_chunks: Vec<GpuTileBackup>,
}

fn expand_symmetry(
    dabs: Vec<BrushDab>,
    sym_x: bool,
    sym_y: bool,
    width: u32,
    height: u32,
) -> Vec<BrushDab> {
    if !sym_x && !sym_y {
        return dabs;
    }
    let wf = width as f32;
    let hf = height as f32;
    let mut out = Vec::with_capacity(
        dabs.len() * (1 + usize::from(sym_x)) * (1 + usize::from(sym_y)),
    );
    for d in dabs {
        out.push(d);
        if sym_x {
            let mut mx = d;
            mx.pos[0] = wf - d.pos[0];
            mx.angle = std::f32::consts::PI - d.angle;
            out.push(mx);
        }
        if sym_y {
            let mut my = d;
            my.pos[1] = hf - d.pos[1];
            my.angle = -d.angle;
            out.push(my);
        }
        if sym_x && sym_y {
            let mut mxy = d;
            mxy.pos[0] = wf - d.pos[0];
            mxy.pos[1] = hf - d.pos[1];
            mxy.angle = d.angle + std::f32::consts::PI;
            out.push(mxy);
        }
    }
    out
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

pub struct Document {
    width: u32,
    height: u32,
    layers: Vec<Layer>,
    active_layer: usize,
    active_stroke: Option<ActiveStroke>,
    history: History,
    composite_buffer: wgpu::Buffer,
    composite_texture: wgpu::Texture,
    composite_texture_view: wgpu::TextureView,
    composite_bind_group_layout: wgpu::BindGroupLayout,
    composite_pipeline: wgpu::ComputePipeline,
}

impl Document {
    pub fn new(gpu: &GpuContext, width: u32, height: u32, background: Color) -> Self {
        let byte_size = (width as u64) * (height as u64) * 4;
        let composite_buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("document_composite_buffer"),
            size: byte_size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let composite_texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("document_composite_texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let composite_texture_view =
            composite_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("composite_compute_shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("shaders/composite.wgsl").into()),
            });

        let composite_bind_group_layout =
            gpu.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("composite_bind_group_layout"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: true },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 2,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: false },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 3,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: true },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                    ],
                });

        let pipeline_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("composite_pipeline_layout"),
                bind_group_layouts: &[Some(&composite_bind_group_layout)],
                immediate_size: 0,
            });

        let composite_pipeline =
            gpu.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("composite_compute_pipeline"),
                    layout: Some(&pipeline_layout),
                    module: &shader,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    cache: None,
                });

        let bg_layer = Layer::new(gpu, "Background", width, height, background);
        Self {
            width,
            height,
            layers: vec![bg_layer],
            active_layer: 0,
            active_stroke: None,
            history: History::default(),
            composite_buffer,
            composite_texture,
            composite_texture_view,
            composite_bind_group_layout,
            composite_pipeline,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    pub fn active_layer_index(&self) -> usize {
        self.active_layer
    }

    pub fn set_history_budget(&mut self, max_entries: usize, max_bytes: u64) {
        self.history.set_budget(max_entries, max_bytes);
    }

    pub fn composite_texture(&self) -> &wgpu::Texture {
        &self.composite_texture
    }

    pub fn composite_texture_view(&self) -> &wgpu::TextureView {
        &self.composite_texture_view
    }

    /// Copies the GPU composite buffer into `composite_texture` (zero CPU readback).
    /// Useful for binding directly in a window/viewport render pass.
    pub fn update_composite_texture(&self, gpu: &GpuContext) {
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("update_composite_texture_encoder"),
            });
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &self.composite_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.width * 4),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::TexelCopyTextureInfo {
                texture: &self.composite_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit(Some(encoder.finish()));
    }

    pub fn layer(&self, index: usize) -> Option<&Layer> {
        self.layers.get(index)
    }

    pub fn layer_mut(&mut self, index: usize) -> Option<&mut Layer> {
        self.layers.get_mut(index)
    }

    pub fn add_layer(&mut self, gpu: &GpuContext, name: impl Into<String>) -> usize {
        let layer = Layer::transparent(gpu, name, self.width, self.height);
        self.layers.push(layer);
        let idx = self.layers.len() - 1;
        self.active_layer = idx;
        idx
    }

    pub fn set_active_layer(&mut self, index: usize) -> Result<(), String> {
        if index >= self.layers.len() {
            return Err(format!("Layer index {index} out of range"));
        }
        self.active_layer = index;
        Ok(())
    }

    pub fn set_layer_blend_mode(
        &mut self,
        index: usize,
        blend_mode: LayerBlendMode,
    ) -> Result<(), String> {
        let layer = self
            .layers
            .get_mut(index)
            .ok_or_else(|| format!("Layer index {index} out of range"))?;
        layer.blend_mode = blend_mode;
        Ok(())
    }

    pub fn set_layer_opacity(&mut self, index: usize, opacity: f32) -> Result<(), String> {
        let layer = self
            .layers
            .get_mut(index)
            .ok_or_else(|| format!("Layer index {index} out of range"))?;
        layer.opacity = opacity.clamp(0.0, 1.0);
        Ok(())
    }

    pub fn set_layer_alpha_lock(&mut self, index: usize, alpha_lock: bool) -> Result<(), String> {
        let layer = self
            .layers
            .get_mut(index)
            .ok_or_else(|| format!("Layer index {index} out of range"))?;
        layer.alpha_lock = alpha_lock;
        Ok(())
    }

    pub fn set_layer_clipped(&mut self, index: usize, clipped: bool) -> Result<(), String> {
        let layer = self
            .layers
            .get_mut(index)
            .ok_or_else(|| format!("Layer index {index} out of range"))?;
        layer.clipped = clipped;
        Ok(())
    }

    pub fn remove_layer(&mut self, index: usize) -> Result<Layer, String> {
        if self.layers.len() <= 1 {
            return Err("Cannot remove the last remaining layer".to_string());
        }
        if index >= self.layers.len() {
            return Err(format!("Layer index {index} out of range"));
        }
        let removed = self.layers.remove(index);
        if self.active_layer >= self.layers.len() {
            self.active_layer = self.layers.len() - 1;
        }
        Ok(removed)
    }

    pub fn move_layer(&mut self, from: usize, to: usize) -> Result<(), String> {
        if from >= self.layers.len() || to >= self.layers.len() {
            return Err(format!("Layer indices ({from}, {to}) out of range"));
        }
        if from == to {
            return Ok(());
        }
        let layer = self.layers.remove(from);
        self.layers.insert(to, layer);
        self.active_layer = to;
        Ok(())
    }

    pub fn duplicate_layer(&mut self, gpu: &GpuContext, index: usize) -> Result<usize, String> {
        let src = self
            .layers
            .get(index)
            .ok_or_else(|| format!("Layer index {index} out of range"))?;
        let mut copy = Layer::transparent(gpu, format!("{} Copy", src.name), self.width, self.height);
        copy.visible = src.visible;
        copy.opacity = src.opacity;
        copy.blend_mode = src.blend_mode;
        copy.alpha_lock = src.alpha_lock;
        copy.clipped = src.clipped;
        copy.surface.copy_from_gpu(gpu, &src.surface);

        let insert_at = index + 1;
        self.layers.insert(insert_at, copy);
        self.active_layer = insert_at;
        Ok(insert_at)
    }

    /// Merges layer `index` down onto layer `index - 1` on the GPU and removes `index`.
    pub fn merge_down(&mut self, gpu: &GpuContext, index: usize) -> Result<usize, String> {
        if index == 0 || index >= self.layers.len() {
            return Err(format!("Cannot merge down layer index {index}"));
        }

        let top = &self.layers[index];
        let base = &self.layers[index - 1];

        let params = CompositeParams {
            canvas_width: self.width,
            canvas_height: self.height,
            origin_x: 0,
            origin_y: 0,
            rect_width: self.width,
            rect_height: self.height,
            opacity: top.opacity,
            blend_mode: top.blend_mode as u32,
            clip_enabled: u32::from(top.clipped),
            _pad: [0; 3],
        };

        let params_buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("merge_down_params_buffer"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });

        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("merge_down_bind_group"),
            layout: &self.composite_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: top.surface.pixel_buffer().as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: base.surface.pixel_buffer().as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: base.surface.pixel_buffer().as_entire_binding(),
                },
            ],
        });

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("merge_down_encoder"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("merge_down_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(self.width.div_ceil(8), self.height.div_ceil(8), 1);
        }
        gpu.queue.submit(Some(encoder.finish()));

        self.layers.remove(index);
        self.active_layer = index - 1;
        Ok(index - 1)
    }

    pub fn clear_layer(&mut self, gpu: &GpuContext, index: usize) -> Result<DirtyRect, String> {
        self.fill_layer(gpu, index, Color::rgba(0.0, 0.0, 0.0, 0.0))
    }

    pub fn fill_layer(
        &mut self,
        gpu: &GpuContext,
        index: usize,
        color: Color,
    ) -> Result<DirtyRect, String> {
        if index >= self.layers.len() {
            return Err(format!("Layer index {index} out of range"));
        }
        let full = DirtyRect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
        let tiles = covered_tiles(full, self.width, self.height);
        let before = self.layers[index].surface.backup_tiles_gpu(gpu, &tiles);
        self.layers[index].surface.fill(gpu, color);
        let after = self.layers[index].surface.backup_tiles_gpu(gpu, &tiles);

        self.history.push(HistoryEntry {
            layer_index: index,
            dirty_rect: full,
            before: vec![before],
            after: vec![after],
        });
        Ok(full)
    }

    /// Tolerant bucket flood fill on the active layer, recorded as a single Undo/Redo entry.
    pub fn flood_fill(
        &mut self,
        gpu: &GpuContext,
        x: u32,
        y: u32,
        color: Color,
        tolerance: u8,
    ) -> Result<Option<DirtyRect>, String> {
        let index = self.active_layer;
        let mut pixels = self.layers[index].surface.readback_rgba(gpu)?;
        let fill_px = color.to_premultiplied_rgba8();

        let Some(dirty_rect) =
            flood_fill_rgba8(&mut pixels, self.width, self.height, x, y, fill_px, tolerance)
        else {
            return Ok(None);
        };

        let tiles = covered_tiles(dirty_rect, self.width, self.height);
        let before = self.layers[index].surface.backup_tiles_gpu(gpu, &tiles);

        let row_bytes = (dirty_rect.width as usize) * 4;
        let stride = (self.width as usize) * 4;
        let mut patch = Vec::with_capacity(row_bytes * (dirty_rect.height as usize));
        for row in 0..dirty_rect.height {
            let src_y = (dirty_rect.y + row) as usize;
            let start = src_y * stride + (dirty_rect.x as usize) * 4;
            patch.extend_from_slice(&pixels[start..start + row_bytes]);
        }
        self.layers[index].surface.write_rect(gpu, dirty_rect, &patch);

        let after = self.layers[index].surface.backup_tiles_gpu(gpu, &tiles);
        self.history.push(HistoryEntry {
            layer_index: index,
            dirty_rect,
            before: vec![before],
            after: vec![after],
        });

        Ok(Some(dirty_rect))
    }

    /// Clears pixels on the active layer inside `selection` (proportional to mask value).
    pub fn clear_selection(
        &mut self,
        gpu: &GpuContext,
        selection: &Selection,
    ) -> Result<Option<DirtyRect>, String> {
        if selection.width() != self.width || selection.height() != self.height {
            return Err("Selection dimensions do not match document".to_string());
        }
        let Some(dirty_rect) = selection.bounds() else {
            return Ok(None);
        };

        let index = self.active_layer;
        let tiles = covered_tiles(dirty_rect, self.width, self.height);
        let before = self.layers[index].surface.backup_tiles_gpu(gpu, &tiles);

        let full = self.layers[index].surface.readback_rgba(gpu)?;
        let row_bytes = (dirty_rect.width as usize) * 4;
        let stride = (self.width as usize) * 4;
        let mut patch = Vec::with_capacity(row_bytes * (dirty_rect.height as usize));

        for row in 0..dirty_rect.height {
            let y = dirty_rect.y + row;
            for col in 0..dirty_rect.width {
                let x = dirty_rect.x + col;
                let idx = (y as usize) * stride + (x as usize) * 4;
                let sel = (selection.get(x, y) as f32) / 255.0;
                let keep = 1.0 - sel;
                patch.push(((full[idx] as f32) * keep).round() as u8);
                patch.push(((full[idx + 1] as f32) * keep).round() as u8);
                patch.push(((full[idx + 2] as f32) * keep).round() as u8);
                patch.push(((full[idx + 3] as f32) * keep).round() as u8);
            }
        }

        self.layers[index].surface.write_rect(gpu, dirty_rect, &patch);
        let after = self.layers[index].surface.backup_tiles_gpu(gpu, &tiles);
        self.history.push(HistoryEntry {
            layer_index: index,
            dirty_rect,
            before: vec![before],
            after: vec![after],
        });

        Ok(Some(dirty_rect))
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn has_active_stroke(&self) -> bool {
        self.active_stroke.is_some()
    }

    /// Starts a live streaming stroke on the active layer.
    pub fn begin_stroke(&mut self, brush: Brush, stabilizer: f32) -> Result<(), String> {
        if self.active_stroke.is_some() {
            return Err("A stroke is already active".to_string());
        }
        let use_stroke_mask = brush.mode != BlendMode::Smudge
            && (brush.color.a < 0.999 || brush.flow < 0.999)
            && brush.hue_jitter <= 0.0
            && brush.value_jitter <= 0.0;
        self.active_stroke = Some(ActiveStroke {
            layer_index: self.active_layer,
            builder: StrokeBuilder::with_stabilizer(brush, stabilizer),
            stroke_color: brush.color,
            stroke_mode: brush.mode as u32,
            use_stroke_mask,
            mask_surface: None,
            symmetry_x: brush.symmetry_x,
            symmetry_y: brush.symmetry_y,
            tip_buffer: None,
            dirty_rect: None,
            backed_up_tiles: HashSet::new(),
            saved_tile_rects: Vec::new(),
            before_chunks: Vec::new(),
        });
        Ok(())
    }

    /// Starts a live streaming stroke with a custom grayscale brush tip texture.
    pub fn begin_stroke_with_tip(
        &mut self,
        gpu: &GpuContext,
        brush: Brush,
        stabilizer: f32,
        tip: &BrushTip,
    ) -> Result<(), String> {
        if self.active_stroke.is_some() {
            return Err("A stroke is already active".to_string());
        }
        let tip_buffer = Canvas::create_tip_buffer(gpu, tip);
        let use_stroke_mask = brush.mode != BlendMode::Smudge
            && (brush.color.a < 0.999 || brush.flow < 0.999)
            && brush.hue_jitter <= 0.0
            && brush.value_jitter <= 0.0;
        let mask_surface = if use_stroke_mask {
            Some(StrokeMaskSurface::new(
                gpu,
                self.width,
                self.height,
                self.layers[self.active_layer].surface.pixel_buffer(),
            ))
        } else {
            None
        };
        self.active_stroke = Some(ActiveStroke {
            layer_index: self.active_layer,
            builder: StrokeBuilder::with_options(brush, stabilizer, tip.width, tip.height),
            stroke_color: brush.color,
            stroke_mode: brush.mode as u32,
            use_stroke_mask,
            mask_surface,
            symmetry_x: brush.symmetry_x,
            symmetry_y: brush.symmetry_y,
            tip_buffer: Some(tip_buffer),
            dirty_rect: None,
            backed_up_tiles: HashSet::new(),
            saved_tile_rects: Vec::new(),
            before_chunks: Vec::new(),
        });
        Ok(())
    }

    /// Starts a live stroke from a ready-made `BrushPreset`.
    pub fn begin_preset(
        &mut self,
        gpu: &GpuContext,
        preset: &crate::presets::BrushPreset,
    ) -> Result<(), String> {
        if let Some(tip) = &preset.tip {
            self.begin_stroke_with_tip(gpu, preset.brush, preset.stabilizer, tip)
        } else {
            self.begin_stroke(preset.brush, preset.stabilizer)
        }
    }

    /// Streams one input point into the active stroke.
    /// Backs up newly touched 64x64 tiles on the GPU before applying dabs.
    /// Returns the incremental `DirtyRect` touched by this point, if any.
    pub fn push_stroke_point(
        &mut self,
        gpu: &GpuContext,
        point: StrokePoint,
    ) -> Result<Option<DirtyRect>, String> {
        let width = self.width;
        let height = self.height;
        let active = self
            .active_stroke
            .as_mut()
            .ok_or_else(|| "No active stroke".to_string())?;

        let raw_dabs = active.builder.push(point);
        if raw_dabs.is_empty() {
            return Ok(None);
        }
        let dabs = expand_symmetry(raw_dabs, active.symmetry_x, active.symmetry_y, width, height);

        let layer = &self.layers[active.layer_index];
        let Some(step_rect) = layer.surface.dirty_rect_for_dabs(&dabs) else {
            return Ok(None);
        };

        let touched = covered_tiles(step_rect, width, height);
        let new_tiles: Vec<DirtyRect> = touched
            .into_iter()
            .filter(|t| active.backed_up_tiles.insert((t.x, t.y)))
            .collect();

        if !new_tiles.is_empty() {
            let backup = layer.surface.backup_tiles_gpu(gpu, &new_tiles);
            active.saved_tile_rects.extend_from_slice(&new_tiles);
            active.before_chunks.push(backup);
        }

        if active.use_stroke_mask {
            let mask_surf = active.mask_surface.get_or_insert_with(|| {
                StrokeMaskSurface::new(gpu, width, height, layer.surface.pixel_buffer())
            });
            mask_surf.apply(
                gpu,
                &layer.surface,
                &dabs,
                step_rect,
                active.stroke_color,
                active.stroke_mode,
                active.tip_buffer.as_ref(),
                layer.alpha_lock,
            );
        } else {
            layer.surface.apply_dabs_with_options(
                gpu,
                &dabs,
                active.tip_buffer.as_ref(),
                layer.alpha_lock,
            );
        }
        active.dirty_rect = Some(union_rect(active.dirty_rect, step_rect));
        Ok(Some(step_rect))
    }

    /// Finalizes the active stroke into a single atomic GPU Undo/Redo entry.
    pub fn end_stroke(&mut self, gpu: &GpuContext) -> Result<Option<DirtyRect>, String> {
        let active = self
            .active_stroke
            .take()
            .ok_or_else(|| "No active stroke".to_string())?;

        let Some(dirty_rect) = active.dirty_rect else {
            return Ok(None);
        };

        let after_backup = self.layers[active.layer_index]
            .surface
            .backup_tiles_gpu(gpu, &active.saved_tile_rects);

        self.history.push(HistoryEntry {
            layer_index: active.layer_index,
            dirty_rect,
            before: active.before_chunks,
            after: vec![after_backup],
        });

        Ok(Some(dirty_rect))
    }

    /// Cancels the active stroke and restores all modified tiles without adding to History.
    pub fn cancel_stroke(&mut self, gpu: &GpuContext) -> Result<Option<DirtyRect>, String> {
        let active = self
            .active_stroke
            .take()
            .ok_or_else(|| "No active stroke".to_string())?;

        if let Some(layer) = self.layers.get(active.layer_index) {
            for chunk in active.before_chunks.iter().rev() {
                layer.surface.restore_tiles_gpu(gpu, chunk);
            }
        }
        Ok(active.dirty_rect)
    }

    /// Convenience wrapper that draws a full stroke in one call using the live stroke lifecycle.
    pub fn draw_stroke(
        &mut self,
        gpu: &GpuContext,
        brush: Brush,
        points: &[StrokePoint],
    ) -> Result<Option<DirtyRect>, String> {
        self.draw_stroke_with_stabilizer(gpu, brush, points, 0.0)
    }

    /// Convenience wrapper that draws a smoothed stroke using exponential stabilization (0.0..=0.95).
    pub fn draw_stroke_with_stabilizer(
        &mut self,
        gpu: &GpuContext,
        brush: Brush,
        points: &[StrokePoint],
        stabilizer: f32,
    ) -> Result<Option<DirtyRect>, String> {
        self.begin_stroke(brush, stabilizer)?;
        for &pt in points {
            self.push_stroke_point(gpu, pt)?;
        }
        self.end_stroke(gpu)
    }

    pub fn undo(&mut self, gpu: &GpuContext) -> Option<DirtyRect> {
        let entry = self.history.undo()?;
        self.apply_tile_backups(gpu, entry.layer_index, &entry.before);
        Some(entry.dirty_rect)
    }

    pub fn redo(&mut self, gpu: &GpuContext) -> Option<DirtyRect> {
        let entry = self.history.redo()?;
        self.apply_tile_backups(gpu, entry.layer_index, &entry.after);
        Some(entry.dirty_rect)
    }

    fn apply_tile_backups(
        &self,
        gpu: &GpuContext,
        layer_index: usize,
        backups: &[GpuTileBackup],
    ) {
        let Some(layer) = self.layers.get(layer_index) else {
            return;
        };
        for backup in backups {
            layer.surface.restore_tiles_gpu(gpu, backup);
        }
    }

    /// Composites all visible layers bottom-to-top inside `rect` on the GPU.
    pub fn composite_rect(&self, gpu: &GpuContext, rect: DirtyRect) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }

        // Clear the target dirty rect in the composite buffer first.
        let zeros = vec![0u8; (rect.width as usize) * 4];
        for row in 0..rect.height {
            let y = (rect.y + row) as u64;
            let offset = (y * (self.width as u64) + (rect.x as u64)) * 4;
            gpu.queue
                .write_buffer(&self.composite_buffer, offset, &zeros);
        }

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("composite_command_encoder"),
            });

        let wg_x = rect.width.div_ceil(8);
        let wg_y = rect.height.div_ceil(8);

        let mut clip_base_idx: Option<usize> = None;
        for (i, layer) in self.layers.iter().enumerate() {
            if !layer.clipped {
                clip_base_idx = Some(i);
            }

            if !layer.visible || layer.opacity <= 0.0 {
                continue;
            }

            let (clip_enabled, clip_buffer) = if layer.clipped {
                if let Some(base_idx) = clip_base_idx {
                    (1u32, self.layers[base_idx].surface.pixel_buffer())
                } else {
                    (0u32, layer.surface.pixel_buffer())
                }
            } else {
                (0u32, layer.surface.pixel_buffer())
            };

            let params = CompositeParams {
                canvas_width: self.width,
                canvas_height: self.height,
                origin_x: rect.x,
                origin_y: rect.y,
                rect_width: rect.width,
                rect_height: rect.height,
                opacity: layer.opacity,
                blend_mode: layer.blend_mode as u32,
                clip_enabled,
                _pad: [0; 3],
            };

            let params_buffer = gpu
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("composite_params_buffer"),
                    contents: bytemuck::bytes_of(&params),
                    usage: wgpu::BufferUsages::UNIFORM,
                });

            let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("composite_bind_group"),
                layout: &self.composite_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: layer.surface.pixel_buffer().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.composite_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: clip_buffer.as_entire_binding(),
                    },
                ],
            });

            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("composite_compute_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(wg_x, wg_y, 1);
        }

        gpu.queue.submit(Some(encoder.finish()));
    }

    pub fn composite_all(&self, gpu: &GpuContext) {
        self.composite_rect(
            gpu,
            DirtyRect {
                x: 0,
                y: 0,
                width: self.width,
                height: self.height,
            },
        );
    }

    /// Samples a single pixel color from the composited document (un-premultiplied RGBA).
    pub fn pick_color(&self, gpu: &GpuContext, x: u32, y: u32) -> Result<Color, String> {
        if x >= self.width || y >= self.height {
            return Err(format!("pick_color ({x}, {y}) out of bounds"));
        }
        self.composite_rect(
            gpu,
            DirtyRect {
                x,
                y,
                width: 1,
                height: 1,
            },
        );

        let offset = ((y as u64) * (self.width as u64) + (x as u64)) * 4;
        let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pick_color_staging"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pick_color_encoder"),
            });
        encoder.copy_buffer_to_buffer(&self.composite_buffer, offset, &staging, 0, 4);
        gpu.queue.submit(Some(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| format!("GPU poll failed: {e}"))?;
        rx.recv()
            .map_err(|e| format!("pick_color channel failed: {e}"))?
            .map_err(|e| format!("pick_color map failed: {e}"))?;

        let view = slice
            .get_mapped_range()
            .map_err(|e| format!("pick_color range failed: {e}"))?;
        let px = [view[0], view[1], view[2], view[3]];
        drop(view);
        staging.unmap();
        Ok(Color::from_premultiplied_rgba8(px))
    }

    /// Reads back the composited premultiplied RGBA8 image from the GPU.
    pub fn readback_composite_rgba(&self, gpu: &GpuContext) -> Result<Vec<u8>, String> {
        let size = (self.width as u64) * (self.height as u64) * 4;
        let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite_readback_buffer"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("composite_readback_encoder"),
            });
        encoder.copy_buffer_to_buffer(&self.composite_buffer, 0, &staging, 0, size);
        gpu.queue.submit(Some(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| format!("GPU poll failed: {e}"))?;

        rx.recv()
            .map_err(|e| format!("Readback channel failed: {e}"))?
            .map_err(|e| format!("Buffer map failed: {e}"))?;

        let data = slice
            .get_mapped_range()
            .map_err(|e| format!("Failed to map range: {e}"))?
            .to_vec();
        staging.unmap();
        Ok(data)
    }

    /// Composites all visible layers and writes the result as a PNG file.
    pub fn save_png<P: AsRef<Path>>(&self, gpu: &GpuContext, path: P) -> Result<(), String> {
        self.composite_all(gpu);
        let mut rgba = self.readback_composite_rgba(gpu)?;

        for px in rgba.chunks_exact_mut(4) {
            let a = px[3];
            if a > 0 && a < 255 {
                let inv = 255.0 / (a as f32);
                px[0] = ((px[0] as f32) * inv).round().clamp(0.0, 255.0) as u8;
                px[1] = ((px[1] as f32) * inv).round().clamp(0.0, 255.0) as u8;
                px[2] = ((px[2] as f32) * inv).round().clamp(0.0, 255.0) as u8;
            }
        }

        let file = File::create(path).map_err(|e| format!("Failed to create PNG: {e}"))?;
        let writer = BufWriter::new(file);
        let mut encoder = png::Encoder::new(writer, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut png_writer = encoder
            .write_header()
            .map_err(|e| format!("Failed to write PNG header: {e}"))?;
        png_writer
            .write_image_data(&rgba)
            .map_err(|e| format!("Failed to write PNG data: {e}"))?;
        Ok(())
    }
}
