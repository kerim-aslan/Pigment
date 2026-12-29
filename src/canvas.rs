use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::brush::{Brush, BrushDab, BrushTip, Color, StrokeBuilder, StrokePoint};
use crate::gpu::GpuContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// GPU layout matching `struct Params` in `src/shaders/brush.wgsl` (32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DispatchParams {
    canvas_width: u32,
    canvas_height: u32,
    origin_x: u32,
    origin_y: u32,
    rect_width: u32,
    rect_height: u32,
    dab_count: u32,
    alpha_lock: u32,
}

/// GPU layout matching `struct MaskParams` in `src/shaders/stroke_mask.wgsl` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaskParams {
    canvas_width: u32,
    canvas_height: u32,
    origin_x: u32,
    origin_y: u32,
    rect_width: u32,
    rect_height: u32,
    dab_count: u32,
    alpha_lock: u32,
    stroke_color: [f32; 4],
    mode: u32,
    _pad: [u32; 3],
}

/// GPU-resident temporary coverage mask & base layer snapshot for bead-free Opacity vs Flow strokes.
pub struct StrokeMaskSurface {
    pub mask_buffer: wgpu::Buffer,
    pub base_buffer: wgpu::Buffer,
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    default_tip_buffer: wgpu::Buffer,
}

impl StrokeMaskSurface {
    pub fn new(gpu: &GpuContext, width: u32, height: u32, src_layer: &wgpu::Buffer) -> Self {
        let byte_size = (width as u64) * (height as u64) * 4;
        let mask_buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stroke_mask_buffer"),
            size: byte_size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let base_buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stroke_base_snapshot"),
            size: byte_size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("stroke_base_copy_encoder"),
            });
        encoder.copy_buffer_to_buffer(src_layer, 0, &base_buffer, 0, byte_size);
        gpu.queue.submit(Some(encoder.finish()));

        let default_tip_buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("stroke_mask_default_tip"),
                contents: bytemuck::cast_slice(&[1.0_f32]),
                usage: wgpu::BufferUsages::STORAGE,
            });

        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("stroke_mask_shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("shaders/stroke_mask.wgsl").into()),
            });

        let bind_group_layout =
            gpu.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("stroke_mask_bgl"),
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
                        wgpu::BindGroupLayoutEntry {
                            binding: 4,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: true },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 5,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: false },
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
                label: Some("stroke_mask_pipeline_layout"),
                bind_group_layouts: &[Some(&bind_group_layout)],
                immediate_size: 0,
            });

        let pipeline = gpu
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("stroke_mask_pipeline"),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some("accumulate_and_composite"),
                compilation_options: Default::default(),
                cache: None,
            });

        Self {
            mask_buffer,
            base_buffer,
            bind_group_layout,
            pipeline,
            default_tip_buffer,
        }
    }

    pub fn apply(
        &self,
        gpu: &GpuContext,
        canvas: &Canvas,
        dabs: &[BrushDab],
        rect: DirtyRect,
        stroke_color: Color,
        mode: u32,
        tip_buffer: Option<&wgpu::Buffer>,
        alpha_lock: bool,
    ) {
        let params = MaskParams {
            canvas_width: canvas.width(),
            canvas_height: canvas.height(),
            origin_x: rect.x,
            origin_y: rect.y,
            rect_width: rect.width,
            rect_height: rect.height,
            dab_count: dabs.len() as u32,
            alpha_lock: u32::from(alpha_lock),
            stroke_color: [stroke_color.r, stroke_color.g, stroke_color.b, stroke_color.a],
            mode,
            _pad: [0; 3],
        };

        let params_buf = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("stroke_mask_params"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let dabs_buf = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("stroke_mask_dabs"),
                contents: bytemuck::cast_slice(dabs),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let tip_res = tip_buffer
            .unwrap_or(&self.default_tip_buffer)
            .as_entire_binding();

        let bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stroke_mask_bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: dabs_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.mask_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: tip_res,
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.base_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: canvas.pixel_buffer().as_entire_binding(),
                },
            ],
        });

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("stroke_mask_encoder"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("stroke_mask_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(rect.width.div_ceil(8), rect.height.div_ceil(8), 1);
        }
        gpu.queue.submit(Some(encoder.finish()));
    }
}

pub struct Canvas {
    width: u32,
    height: u32,
    pixel_buffer: wgpu::Buffer,
    default_tip_buffer: wgpu::Buffer,
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
}

impl Canvas {
    pub fn new(gpu: &GpuContext, width: u32, height: u32, clear_color: Color) -> Self {
        let pixel_count = (width as usize) * (height as usize);
        let px = clear_color.to_premultiplied_rgba8();
        let packed = u32::from_le_bytes(px);
        let init_data = vec![packed; pixel_count];

        let pixel_buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("canvas_pixel_buffer"),
                contents: bytemuck::cast_slice(&init_data),
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
            });

        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("brush_compute_shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("shaders/brush.wgsl").into()),
            });

        let default_tip_buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("default_brush_tip_buffer"),
                contents: bytemuck::cast_slice(&[1.0_f32]),
                usage: wgpu::BufferUsages::STORAGE,
            });

        let bind_group_layout =
            gpu.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("brush_bind_group_layout"),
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
                label: Some("brush_pipeline_layout"),
                bind_group_layouts: &[Some(&bind_group_layout)],
                immediate_size: 0,
            });

        let pipeline = gpu
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("brush_compute_pipeline"),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });

        Self {
            width,
            height,
            pixel_buffer,
            default_tip_buffer,
            bind_group_layout,
            pipeline,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixel_buffer(&self) -> &wgpu::Buffer {
        &self.pixel_buffer
    }

    /// Computes the bounding box of a slice of dabs clamped to the canvas.
    pub fn dirty_rect_for_dabs(&self, dabs: &[BrushDab]) -> Option<DirtyRect> {
        self.compute_dirty_rect(dabs)
    }

    /// Reads a rectangular region of premultiplied RGBA8 pixels back from the GPU.
    pub fn read_rect(&self, gpu: &GpuContext, rect: DirtyRect) -> Result<Vec<u8>, String> {
        let row_bytes = (rect.width as usize) * 4;
        let full = self.readback_rgba(gpu)?;
        let mut out = Vec::with_capacity(row_bytes * (rect.height as usize));
        for row in 0..rect.height {
            let y = (rect.y + row) as usize;
            let start = (y * (self.width as usize) + (rect.x as usize)) * 4;
            out.extend_from_slice(&full[start..start + row_bytes]);
        }
        Ok(out)
    }

    /// Backs up the given tile rectangles into a compact GPU buffer (zero CPU readback).
    pub fn backup_tiles_gpu(
        &self,
        gpu: &GpuContext,
        rects: &[DirtyRect],
    ) -> crate::history::GpuTileBackup {
        let byte_size = crate::history::tiles_byte_size(rects).max(4);
        let backup = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("history_tile_backup"),
            size: byte_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("backup_tiles_encoder"),
            });

        let mut dst_offset = 0u64;
        for &rect in rects {
            let row_bytes = (rect.width as u64) * 4;
            for row in 0..rect.height {
                let src_y = (rect.y + row) as u64;
                let src_offset = (src_y * (self.width as u64) + (rect.x as u64)) * 4;
                encoder.copy_buffer_to_buffer(
                    &self.pixel_buffer,
                    src_offset,
                    &backup,
                    dst_offset,
                    row_bytes,
                );
                dst_offset += row_bytes;
            }
        }

        gpu.queue.submit(Some(encoder.finish()));

        crate::history::GpuTileBackup {
            tiles: rects.to_vec(),
            buffer: std::sync::Arc::new(backup),
            byte_size,
        }
    }

    /// Restores tile rectangles directly from a GPU backup buffer (zero CPU upload).
    pub fn restore_tiles_gpu(&self, gpu: &GpuContext, backup: &crate::history::GpuTileBackup) {
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("restore_tiles_encoder"),
            });

        let mut src_offset = 0u64;
        for &rect in &backup.tiles {
            let row_bytes = (rect.width as u64) * 4;
            for row in 0..rect.height {
                let dst_y = (rect.y + row) as u64;
                let dst_offset = (dst_y * (self.width as u64) + (rect.x as u64)) * 4;
                encoder.copy_buffer_to_buffer(
                    &backup.buffer,
                    src_offset,
                    &self.pixel_buffer,
                    dst_offset,
                    row_bytes,
                );
                src_offset += row_bytes;
            }
        }

        gpu.queue.submit(Some(encoder.finish()));
    }

    /// Uploads a tightly packed premultiplied RGBA8 rectangular patch to the GPU.
    pub fn write_rect(&self, gpu: &GpuContext, rect: DirtyRect, pixels: &[u8]) {
        let row_bytes = (rect.width as usize) * 4;
        debug_assert_eq!(pixels.len(), row_bytes * (rect.height as usize));
        for row in 0..rect.height {
            let y = (rect.y + row) as u64;
            let dst_offset = (y * (self.width as u64) + (rect.x as u64)) * 4;
            let src_start = (row as usize) * row_bytes;
            gpu.queue.write_buffer(
                &self.pixel_buffer,
                dst_offset,
                &pixels[src_start..src_start + row_bytes],
            );
        }
    }

    /// Interpolates a stroke into dabs and dispatches them on the GPU.
    pub fn draw_stroke(
        &self,
        gpu: &GpuContext,
        brush: Brush,
        points: &[StrokePoint],
    ) -> Option<DirtyRect> {
        let mut builder = StrokeBuilder::new(brush);
        let mut dabs = Vec::new();
        for &pt in points {
            dabs.extend(builder.push(pt));
        }
        self.apply_dabs(gpu, &dabs)
    }

    /// Dispatches a batch of brush dabs over their combined bounding box (dirty rect).
    pub fn apply_dabs(&self, gpu: &GpuContext, dabs: &[BrushDab]) -> Option<DirtyRect> {
        self.apply_dabs_with_options(gpu, dabs, None, false)
    }

    /// Dispatches a batch of brush dabs using an optional custom GPU tip mask buffer and alpha lock.
    pub fn apply_dabs_with_options(
        &self,
        gpu: &GpuContext,
        dabs: &[BrushDab],
        tip_buffer: Option<&wgpu::Buffer>,
        alpha_lock: bool,
    ) -> Option<DirtyRect> {
        if dabs.is_empty() {
            return None;
        }

        let rect = self.compute_dirty_rect(dabs)?;

        let params = DispatchParams {
            canvas_width: self.width,
            canvas_height: self.height,
            origin_x: rect.x,
            origin_y: rect.y,
            rect_width: rect.width,
            rect_height: rect.height,
            dab_count: dabs.len() as u32,
            alpha_lock: u32::from(alpha_lock),
        };

        let params_buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("brush_params_buffer"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });

        let dabs_buffer = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("brush_dabs_buffer"),
                contents: bytemuck::cast_slice(dabs),
                usage: wgpu::BufferUsages::STORAGE,
            });

        let tip_res = tip_buffer
            .unwrap_or(&self.default_tip_buffer)
            .as_entire_binding();

        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("brush_bind_group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: dabs_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.pixel_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: tip_res,
                },
            ],
        });

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("brush_command_encoder"),
            });

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("brush_compute_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            let wg_x = rect.width.div_ceil(8);
            let wg_y = rect.height.div_ceil(8);
            pass.dispatch_workgroups(wg_x, wg_y, 1);
        }

        gpu.queue.submit(Some(encoder.finish()));
        Some(rect)
    }

    /// Fills the entire canvas buffer with a solid color.
    pub fn fill(&self, gpu: &GpuContext, color: Color) {
        let px = color.to_premultiplied_rgba8();
        let packed = u32::from_le_bytes(px);
        let data = vec![packed; (self.width as usize) * (self.height as usize)];
        gpu.queue
            .write_buffer(&self.pixel_buffer, 0, bytemuck::cast_slice(&data));
    }

    /// Copies the entire pixel buffer from another same-sized canvas on the GPU.
    pub fn copy_from_gpu(&self, gpu: &GpuContext, src: &Canvas) {
        let size = (self.width as u64) * (self.height as u64) * 4;
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("canvas_copy_encoder"),
            });
        encoder.copy_buffer_to_buffer(&src.pixel_buffer, 0, &self.pixel_buffer, 0, size);
        gpu.queue.submit(Some(encoder.finish()));
    }

    pub fn create_tip_buffer(gpu: &GpuContext, tip: &BrushTip) -> wgpu::Buffer {
        gpu.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("custom_brush_tip_buffer"),
                contents: bytemuck::cast_slice(&tip.mask),
                usage: wgpu::BufferUsages::STORAGE,
            })
    }

    /// Reads the entire premultiplied RGBA8 canvas back from the GPU.
    pub fn readback_rgba(&self, gpu: &GpuContext) -> Result<Vec<u8>, String> {
        let size = (self.width as u64) * (self.height as u64) * 4;
        let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("canvas_readback_buffer"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("canvas_readback_encoder"),
            });
        encoder.copy_buffer_to_buffer(&self.pixel_buffer, 0, &staging, 0, size);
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

    /// Exports the canvas to a PNG file (converts premultiplied RGBA8 to straight RGBA8).
    pub fn save_png<P: AsRef<Path>>(&self, gpu: &GpuContext, path: P) -> Result<(), String> {
        let mut rgba = self.readback_rgba(gpu)?;

        // Un-premultiply for standard PNG RGBA8 output.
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

    fn compute_dirty_rect(&self, dabs: &[BrushDab]) -> Option<DirtyRect> {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        for dab in dabs {
            min_x = min_x.min(dab.pos[0] - dab.radius - 1.0);
            min_y = min_y.min(dab.pos[1] - dab.radius - 1.0);
            max_x = max_x.max(dab.pos[0] + dab.radius + 1.0);
            max_y = max_y.max(dab.pos[1] + dab.radius + 1.0);
        }

        let x0 = min_x.floor().max(0.0) as u32;
        let y0 = min_y.floor().max(0.0) as u32;
        let x1 = (max_x.ceil().max(0.0) as u32).min(self.width);
        let y1 = (max_y.ceil().max(0.0) as u32).min(self.height);

        if x1 <= x0 || y1 <= y0 {
            return None;
        }

        Some(DirtyRect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    }
}
