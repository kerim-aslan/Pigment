pub mod brush;
pub mod canvas;
pub mod document;
pub mod gpu;
pub mod history;
pub mod layer;
pub mod presets;
pub mod project;
pub mod selection;

pub use brush::{BlendMode, Brush, BrushDab, BrushTip, Color, StrokeBuilder, StrokePoint};
pub use canvas::{Canvas, DirtyRect};
pub use document::Document;
pub use gpu::GpuContext;
pub use history::{GpuTileBackup, History, HistoryEntry, TILE_SIZE, covered_tiles, tiles_byte_size};
pub use layer::{Layer, LayerBlendMode};
pub use presets::BrushPreset;
pub use project::{load_project, save_project};
pub use selection::{Selection, flood_fill_rgba8};
