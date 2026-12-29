use crate::brush::Color;
use crate::canvas::Canvas;
use crate::gpu::GpuContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum LayerBlendMode {
    Normal = 0,
    Multiply = 1,
    Screen = 2,
    Overlay = 3,
    Add = 4,
}

pub struct Layer {
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    pub blend_mode: LayerBlendMode,
    /// When enabled, brush strokes cannot modify the layer's existing alpha channel.
    pub alpha_lock: bool,
    /// When enabled, the layer is masked to the alpha of the nearest unclipped layer below it.
    pub clipped: bool,
    pub surface: Canvas,
}

impl Layer {
    pub fn new(
        gpu: &GpuContext,
        name: impl Into<String>,
        width: u32,
        height: u32,
        fill: Color,
    ) -> Self {
        Self {
            name: name.into(),
            visible: true,
            opacity: 1.0,
            blend_mode: LayerBlendMode::Normal,
            alpha_lock: false,
            clipped: false,
            surface: Canvas::new(gpu, width, height, fill),
        }
    }

    pub fn transparent(gpu: &GpuContext, name: impl Into<String>, width: u32, height: u32) -> Self {
        Self::new(gpu, name, width, height, Color::rgba(0.0, 0.0, 0.0, 0.0))
    }
}
