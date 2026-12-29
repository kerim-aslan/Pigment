use std::sync::Arc;

use crate::canvas::DirtyRect;

/// Internal tile size (matches Krita's 64x64 tile granularity for compact undo deltas).
pub const TILE_SIZE: u32 = 64;

/// A compact GPU-resident snapshot of one or more 64x64 tiles.
#[derive(Clone, Debug)]
pub struct GpuTileBackup {
    pub tiles: Vec<DirtyRect>,
    /// Packed tightly row-by-row for each rect in `tiles`.
    pub buffer: Arc<wgpu::Buffer>,
    pub byte_size: u64,
}

/// Returns the list of tile rectangles (clamped to canvas bounds) intersecting `dirty`.
pub fn covered_tiles(dirty: DirtyRect, canvas_width: u32, canvas_height: u32) -> Vec<DirtyRect> {
    if dirty.width == 0 || dirty.height == 0 {
        return Vec::new();
    }

    let x_end = (dirty.x + dirty.width).min(canvas_width);
    let y_end = (dirty.y + dirty.height).min(canvas_height);
    if x_end <= dirty.x || y_end <= dirty.y {
        return Vec::new();
    }

    let tx0 = dirty.x / TILE_SIZE;
    let ty0 = dirty.y / TILE_SIZE;
    let tx1 = (x_end - 1) / TILE_SIZE;
    let ty1 = (y_end - 1) / TILE_SIZE;

    let mut tiles = Vec::with_capacity(((tx1 - tx0 + 1) * (ty1 - ty0 + 1)) as usize);
    for ty in ty0..=ty1 {
        let y = ty * TILE_SIZE;
        let h = TILE_SIZE.min(canvas_height - y);
        for tx in tx0..=tx1 {
            let x = tx * TILE_SIZE;
            let w = TILE_SIZE.min(canvas_width - x);
            tiles.push(DirtyRect {
                x,
                y,
                width: w,
                height: h,
            });
        }
    }
    tiles
}

pub fn tiles_byte_size(tiles: &[DirtyRect]) -> u64 {
    tiles
        .iter()
        .map(|r| (r.width as u64) * (r.height as u64) * 4)
        .sum()
}

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub layer_index: usize,
    pub dirty_rect: DirtyRect,
    pub before: Vec<GpuTileBackup>,
    pub after: Vec<GpuTileBackup>,
}

pub struct History {
    undo_stack: Vec<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    max_entries: usize,
    max_bytes: u64,
}

impl Default for History {
    fn default() -> Self {
        Self::with_budget(64, 128 * 1024 * 1024)
    }
}

impl History {
    pub fn new(max_entries: usize) -> Self {
        Self::with_budget(max_entries, 128 * 1024 * 1024)
    }

    pub fn with_budget(max_entries: usize, max_bytes: u64) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1024),
        }
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    pub fn set_budget(&mut self, max_entries: usize, max_bytes: u64) {
        self.max_entries = max_entries.max(1);
        self.max_bytes = max_bytes.max(1024);
        self.enforce_budget();
    }

    pub fn push(&mut self, entry: HistoryEntry) {
        self.redo_stack.clear();
        self.undo_stack.push(entry);
        self.enforce_budget();
    }

    fn enforce_budget(&mut self) {
        while self.undo_stack.len() > self.max_entries {
            self.undo_stack.remove(0);
        }
        while self.undo_stack.len() > 1 && self.memory_bytes() > self.max_bytes {
            self.undo_stack.remove(0);
        }
    }

    pub fn undo(&mut self) -> Option<HistoryEntry> {
        let entry = self.undo_stack.pop()?;
        self.redo_stack.push(entry.clone());
        Some(entry)
    }

    pub fn redo(&mut self) -> Option<HistoryEntry> {
        let entry = self.redo_stack.pop()?;
        self.undo_stack.push(entry.clone());
        Some(entry)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Total GPU VRAM bytes reserved across undo + redo tile backups.
    pub fn memory_bytes(&self) -> u64 {
        let sum = |stack: &[HistoryEntry]| -> u64 {
            stack
                .iter()
                .flat_map(|e| e.before.iter().chain(e.after.iter()))
                .map(|b| b.byte_size)
                .sum()
        };
        sum(&self.undo_stack) + sum(&self.redo_stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covered_tiles_spans_expected_grid() {
        let tiles = covered_tiles(
            DirtyRect {
                x: 60,
                y: 60,
                width: 10,
                height: 10,
            },
            256,
            256,
        );
        assert_eq!(tiles.len(), 4);
        assert_eq!(
            tiles[0],
            DirtyRect {
                x: 0,
                y: 0,
                width: 64,
                height: 64
            }
        );
        assert_eq!(
            tiles[3],
            DirtyRect {
                x: 64,
                y: 64,
                width: 64,
                height: 64
            }
        );
    }

    #[test]
    fn covered_tiles_clamps_to_canvas_edge() {
        let tiles = covered_tiles(
            DirtyRect {
                x: 90,
                y: 90,
                width: 20,
                height: 20,
            },
            100,
            100,
        );
        assert_eq!(tiles.len(), 1);
        assert_eq!(
            tiles[0],
            DirtyRect {
                x: 64,
                y: 64,
                width: 36,
                height: 36
            }
        );
    }

    #[test]
    fn tiles_byte_size_matches_rgba8() {
        let tiles = [
            DirtyRect {
                x: 0,
                y: 0,
                width: 64,
                height: 64,
            },
            DirtyRect {
                x: 64,
                y: 0,
                width: 32,
                height: 64,
            },
        ];
        assert_eq!(tiles_byte_size(&tiles), (64 * 64 + 32 * 64) * 4);
    }
}
