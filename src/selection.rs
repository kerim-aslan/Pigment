use crate::canvas::DirtyRect;

/// Single-channel grayscale selection mask (0 = unselected, 255 = fully selected).
#[derive(Clone, Debug)]
pub struct Selection {
    width: u32,
    height: u32,
    mask: Vec<u8>,
}

impl Selection {
    pub fn empty(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            mask: vec![0; (width as usize) * (height as usize)],
        }
    }

    pub fn all(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            mask: vec![255; (width as usize) * (height as usize)],
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn mask(&self) -> &[u8] {
        &self.mask
    }

    pub fn clear(&mut self) {
        self.mask.fill(0);
    }

    pub fn select_all(&mut self) {
        self.mask.fill(255);
    }

    pub fn invert(&mut self) {
        for v in &mut self.mask {
            *v = 255 - *v;
        }
    }

    pub fn get(&self, x: u32, y: u32) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.mask[(y as usize) * (self.width as usize) + (x as usize)]
    }

    pub fn select_rect(&mut self, rect: DirtyRect, value: u8) {
        let x0 = rect.x.min(self.width);
        let y0 = rect.y.min(self.height);
        let x1 = (rect.x.saturating_add(rect.width)).min(self.width);
        let y1 = (rect.y.saturating_add(rect.height)).min(self.height);
        let stride = self.width as usize;
        for y in y0..y1 {
            let row = (y as usize) * stride;
            for x in x0..x1 {
                self.mask[row + (x as usize)] = value;
            }
        }
    }

    pub fn select_ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, value: u8) {
        if rx <= 0.0 || ry <= 0.0 {
            return;
        }
        let x0 = (cx - rx).floor().max(0.0) as u32;
        let y0 = (cy - ry).floor().max(0.0) as u32;
        let x1 = ((cx + rx).ceil().max(0.0) as u32).min(self.width);
        let y1 = ((cy + ry).ceil().max(0.0) as u32).min(self.height);
        let stride = self.width as usize;
        for y in y0..y1 {
            let dy = (y as f32 + 0.5 - cy) / ry;
            let row = (y as usize) * stride;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5 - cx) / rx;
                if dx * dx + dy * dy <= 1.0 {
                    self.mask[row + (x as usize)] = value;
                }
            }
        }
    }

    pub fn bounds(&self) -> Option<DirtyRect> {
        let mut min_x = self.width;
        let mut min_y = self.height;
        let mut max_x = 0u32;
        let mut max_y = 0u32;
        let mut any = false;
        let stride = self.width as usize;

        for y in 0..self.height {
            let row = (y as usize) * stride;
            for x in 0..self.width {
                if self.mask[row + (x as usize)] > 0 {
                    any = true;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x + 1);
                    max_y = max_y.max(y + 1);
                }
            }
        }

        if !any {
            None
        } else {
            Some(DirtyRect {
                x: min_x,
                y: min_y,
                width: max_x - min_x,
                height: max_y - min_y,
            })
        }
    }
}

/// CPU flood fill (BFS) on premultiplied RGBA8 buffer. Returns the modified `DirtyRect`.
pub fn flood_fill_rgba8(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    start_x: u32,
    start_y: u32,
    fill_color: [u8; 4],
    tolerance: u8,
) -> Option<DirtyRect> {
    if start_x >= width || start_y >= height {
        return None;
    }

    let w = width as usize;
    let h = height as usize;
    let start_idx = ((start_y as usize) * w + (start_x as usize)) * 4;
    let target = [
        pixels[start_idx],
        pixels[start_idx + 1],
        pixels[start_idx + 2],
        pixels[start_idx + 3],
    ];
    if target == fill_color {
        return None;
    }

    let tol = tolerance as i32;
    let matches = |buf: &[u8], idx: usize| -> bool {
        (buf[idx] as i32 - target[0] as i32).abs() <= tol
            && (buf[idx + 1] as i32 - target[1] as i32).abs() <= tol
            && (buf[idx + 2] as i32 - target[2] as i32).abs() <= tol
            && (buf[idx + 3] as i32 - target[3] as i32).abs() <= tol
    };

    let mut visited = vec![false; w * h];
    let mut stack = Vec::with_capacity(1024);
    stack.push((start_x, start_y));
    visited[(start_y as usize) * w + (start_x as usize)] = true;

    let mut min_x = start_x;
    let mut min_y = start_y;
    let mut max_x = start_x + 1;
    let mut max_y = start_y + 1;

    while let Some((x, y)) = stack.pop() {
        let p_idx = ((y as usize) * w + (x as usize)) * 4;
        pixels[p_idx..p_idx + 4].copy_from_slice(&fill_color);

        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x + 1);
        max_y = max_y.max(y + 1);

        let neighbors = [
            x.checked_sub(1).map(|nx| (nx, y)),
            (x + 1 < width).then_some((x + 1, y)),
            y.checked_sub(1).map(|ny| (x, ny)),
            (y + 1 < height).then_some((x, y + 1)),
        ];

        for (nx, ny) in neighbors.into_iter().flatten() {
            let v_idx = (ny as usize) * w + (nx as usize);
            if !visited[v_idx] && matches(pixels, v_idx * 4) {
                visited[v_idx] = true;
                stack.push((nx, ny));
            }
        }
    }

    Some(DirtyRect {
        x: min_x,
        y: min_y,
        width: max_x - min_x,
        height: max_y - min_y,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_rect_invert_and_bounds() {
        let mut sel = Selection::empty(100, 100);
        assert!(sel.bounds().is_none());

        sel.select_rect(
            DirtyRect {
                x: 10,
                y: 20,
                width: 30,
                height: 40,
            },
            255,
        );
        assert_eq!(sel.get(15, 25), 255);
        assert_eq!(sel.get(5, 5), 0);
        assert_eq!(
            sel.bounds(),
            Some(DirtyRect {
                x: 10,
                y: 20,
                width: 30,
                height: 40
            })
        );

        sel.invert();
        assert_eq!(sel.get(15, 25), 0);
        assert_eq!(sel.get(5, 5), 255);
    }

    #[test]
    fn flood_fill_respects_boundary_and_tolerance() {
        let w = 5u32;
        let h = 5u32;
        let white = [255, 255, 255, 255];
        let black = [0, 0, 0, 255];
        let red = [255, 0, 0, 255];
        let mut buf = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                if x == 2 && y < 5 {
                    buf.extend_from_slice(&black);
                } else {
                    buf.extend_from_slice(&white);
                }
            }
        }

        let dirty = flood_fill_rgba8(&mut buf, w, h, 0, 0, red, 0).unwrap();
        assert_eq!(dirty, DirtyRect { x: 0, y: 0, width: 2, height: 5 });
        // Left side filled with red, barrier & right side untouched.
        assert_eq!(&buf[0..4], &red);
        assert_eq!(&buf[2 * 4..3 * 4], &black);
        assert_eq!(&buf[3 * 4..4 * 4], &white);
    }
}
