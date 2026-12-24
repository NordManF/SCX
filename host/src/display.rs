//! External display rasterizer + effect-rectangle scene diff.
//!
//! The user Lua script's Display proxy calls these methods through Lua-host
//! closures. Draw commands accumulate in a pending op list (matching the
//! original server `sv.buffer.data` semantics) until `update()` sets a flag;
//! at the end of the computer tick the pending ops are applied to the pixel
//! canvas and a greedy rectangle decomposition is diffed against the last
//! scene sent to the game. The diff is encoded as compact binary ops that
//! the client applies to ShapeRenderablePixel shell effects.

use std::collections::HashMap;
use std::sync::Arc;

pub const EMPTY: u32 = 0xFFFF_FFFF;
const TILE: usize = 64;
/// Above this many rectangles a scene is considered unrenderable by per-rect
/// effects (e.g. a full-screen random pixel fill) and is downsampled to a
/// coarse block mosaic so the client never has to create hundreds of
/// thousands of effects. Configurable via `--max-rects N` or
/// %TEMP%\scx-maxrects.txt (runtime tuning for testing engine limits).
static MAX_FINE_RECTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(100000);

pub fn set_max_fine_rects(n: usize) {
    if (200..=60000).contains(&n) {
        MAX_FINE_RECTS.store(n, std::sync::atomic::Ordering::Relaxed);
    }
}

#[inline]
fn max_fine_rects() -> usize {
    MAX_FINE_RECTS.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Debug)]
pub struct FontData {
    pub width: i32,
    pub height: i32,
    pub charset: HashMap<String, Vec<String>>,
    pub error: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub sx: u16,
    pub sy: u16,
    pub color: u32,
}

#[derive(Clone, Debug)]
enum Pending {
    Clear(u32),
    Pixel(i32, i32, u32),
    Line(i32, i32, i32, i32, u32),
    Circle(i32, i32, i32, u32, bool),
    Triangle(i32, i32, i32, i32, i32, i32, u32, bool),
    Rect(i32, i32, i32, i32, u32, bool),
    Points(Vec<i32>, u32),
    Text {
        x: i32,
        y: i32,
        text: String,
        color: u32,
        font: Arc<FontData>,
        max_width: f64,
        wrap: bool,
    },
}

/// Native multidisplay: a composite canvas spanning several physical
/// displays laid out in a grid (row-major `children`). Drawing goes to the
/// composite canvas; `update()` blits the slices into the physical Displays,
/// which then send their normal mirror blocks.
#[derive(Clone)]
pub struct MultiInfo {
    pub children: Vec<u32>,
    pub cols: u32,
    pub rows: u32,
}

#[derive(Clone, Copy)]
struct SentRect {
    id: u32,
    rect: Rect,
}

pub struct Display {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pixels: Vec<u32>,
    pending: Vec<Pending>,
    update_flag: bool,
    /// Pending ops were applied early (getPixel before the next commit);
    /// commit() must still run even though `pending` is now empty.
    pending_applied: bool,
    back_color: u32,
    sent_back_color: u32,
    sent: Vec<SentRect>,
    next_id: u32,
    threshold: f64,
    had_scene: bool,
    clip_x0: i32,
    clip_y0: i32,
    clip_x1: i32,
    clip_y1: i32,
    tiles_x: usize,
    tiles_y: usize,
    tile_rects: Vec<Vec<Rect>>,
    dirty: Vec<bool>,
    dirty_all: bool,
    visited_buf: Vec<bool>,
    mirror: bool,
    sent_raster: Vec<u32>,
    multi: Option<MultiInfo>,
}

fn round_i(v: f64) -> i32 {
    (v + 0.5).floor() as i32
}

impl Display {
    pub fn new(id: u32, width: u32, height: u32) -> Self {
        let npix = (width as usize).saturating_mul(height as usize);
        Display {
            id,
            width,
            height,
            pixels: vec![EMPTY; npix],
            pending: Vec::new(),
            update_flag: false,
            pending_applied: false,
            back_color: 0,
            sent_back_color: 0,
            sent: Vec::new(),
            next_id: 1,
            threshold: 0.005,
            had_scene: false,
            clip_x0: 1,
            clip_y0: 1,
            clip_x1: width as i32,
            clip_y1: height as i32,
            tiles_x: (width as usize + TILE - 1) / TILE,
            tiles_y: (height as usize + TILE - 1) / TILE,
            tile_rects: vec![Vec::new(); ((width as usize + TILE - 1) / TILE) * ((height as usize + TILE - 1) / TILE)],
            dirty: vec![true; ((width as usize + TILE - 1) / TILE) * ((height as usize + TILE - 1) / TILE)],
            dirty_all: true,
            visited_buf: vec![false; TILE * TILE],
            mirror: false,
            sent_raster: Vec::new(),
            multi: None,
        }
    }

    pub fn new_multi(
        id: u32,
        width: u32,
        height: u32,
        children: Vec<u32>,
        cols: u32,
        rows: u32,
    ) -> Self {
        let mut d = Display::new(id, width, height);
        d.multi = Some(MultiInfo {
            children,
            cols,
            rows,
        });
        d
    }

    pub fn multi(&self) -> Option<&MultiInfo> {
        self.multi.as_ref()
    }

    /// Apply queued ops to the canvas right now and clear the update flag
    /// (composite displays are never committed themselves).
    pub fn apply_pending_now(&mut self) {
        if !self.pending.is_empty() {
            self.apply_pending();
        }
        self.update_flag = false;
        self.pending_applied = false;
    }

    /// Copy a `sw x sh` slice at (sx, sy) of `src` into this display and
    /// schedule a mirror commit. Used by the native multidisplay update.
    pub fn blit_from(&mut self, src: &Display, sx: usize, sy: usize, sw: usize, sh: usize) {
        let dw = self.width as usize;
        let dh = self.height as usize;
        let srcw = src.width as usize;
        let srch = src.height as usize;
        let cw = sw.min(dw);
        let ch = sh.min(dh);
        for y in 0..ch {
            let syy = sy + y;
            if syy >= srch {
                break;
            }
            let dst_row = y * dw;
            let src_row = syy * srcw;
            for x in 0..cw {
                let sxx = sx + x;
                if sxx >= srcw {
                    break;
                }
                self.pixels[dst_row + x] = src.pixels[src_row + sxx];
            }
        }
        self.back_color = src.back_color;
        self.dirty.fill(true);
        self.dirty_all = true;
        // Forces commit_mirror_blocks past its empty-pending gate.
        self.pending_applied = true;
        self.update_flag = true;
    }

    /// Mirror mode: commit() is replaced by tile-diff raster frame blocks.
    pub fn set_mirror(&mut self, on: bool) {
        self.mirror = on;
    }

    pub fn is_mirror(&self) -> bool {
        self.mirror
    }

    #[inline]
    fn mark_tile(&mut self, x: i32, y: i32) {
        if x >= 1 && y >= 1 && (x as u32) <= self.width && (y as u32) <= self.height {
            let tx = (x as usize - 1) / TILE;
            let ty = (y as usize - 1) / TILE;
            self.dirty[ty * self.tiles_x + tx] = true;
        }
    }

    fn mark_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        if x1 < 1 || y1 < 1 || x0 > self.width as i32 || y0 > self.height as i32 {
            return;
        }
        let tx0 = (x0.max(1) as usize - 1) / TILE;
        let ty0 = (y0.max(1) as usize - 1) / TILE;
        let tx1 = (x1.min(self.width as i32) as usize - 1) / TILE;
        let ty1 = (y1.min(self.height as i32) as usize - 1) / TILE;
        for ty in ty0..=ty1 {
            let row = ty * self.tiles_x;
            for tx in tx0..=tx1 {
                self.dirty[row + tx] = true;
            }
        }
    }

    pub fn set_clip(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let x0 = (x + 0.5).floor() as i32;
        let y0 = (y + 0.5).floor() as i32;
        let x1 = x0 + (w + 0.5).floor() as i32 - 1;
        let y1 = y0 + (h + 0.5).floor() as i32 - 1;
        self.clip_x0 = x0.max(1);
        self.clip_y0 = y0.max(1);
        self.clip_x1 = x1.min(self.width as i32);
        self.clip_y1 = y1.min(self.height as i32);
    }

    pub fn reset_clip(&mut self) {
        self.clip_x0 = 1;
        self.clip_y0 = 1;
        self.clip_x1 = self.width as i32;
        self.clip_y1 = self.height as i32;
    }

    pub fn threshold(&self) -> f64 {
        self.threshold
    }
    pub fn set_threshold(&mut self, v: f64) {
        self.threshold = v;
    }

    #[inline]
    fn put(&mut self, x: i32, y: i32, color: u32) {
        if x >= self.clip_x0
            && x <= self.clip_x1
            && y >= self.clip_y0
            && y <= self.clip_y1
            && x > 0
            && y > 0
            && (x as u32) <= self.width
            && (y as u32) <= self.height
        {
            let idx = (y as usize - 1) * self.width as usize + (x as usize - 1);
            self.pixels[idx] = color & 0x00FF_FFFF;
            self.dirty[(y as usize - 1) / TILE * self.tiles_x + (x as usize - 1) / TILE] = true;
        }
    }

    fn put_no_clip(&mut self, x: i32, y: i32, color: u32) {
        self.put(x, y, color);
    }

    pub fn clear(&mut self, color: u32) {
        // Original clear() replaces the pending server buffer entirely.
        self.pending.clear();
        self.pending.push(Pending::Clear(color & 0x00FF_FFFF));
    }

    pub fn pixel_pending(&mut self, x: f64, y: f64, color: u32) {
        self.pending
            .push(Pending::Pixel(round_i(x), round_i(y), color & 0x00FF_FFFF));
    }

    pub fn line_pending(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, color: u32) {
        self.pending.push(Pending::Line(
            round_i(x0),
            round_i(y0),
            round_i(x1),
            round_i(y1),
            color & 0x00FF_FFFF,
        ));
    }

    pub fn circle_pending(&mut self, x: f64, y: f64, r: f64, color: u32, filled: bool) {
        self.pending.push(Pending::Circle(
            round_i(x),
            round_i(y),
            round_i(r),
            color & 0x00FF_FFFF,
            filled,
        ));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn triangle_pending(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x3: f64,
        y3: f64,
        color: u32,
        filled: bool,
    ) {
        self.pending.push(Pending::Triangle(
            round_i(x1),
            round_i(y1),
            round_i(x2),
            round_i(y2),
            round_i(x3),
            round_i(y3),
            color & 0x00FF_FFFF,
            filled,
        ));
    }

    pub fn rect_pending(&mut self, x: f64, y: f64, w: f64, h: f64, color: u32, filled: bool) {
        self.pending.push(Pending::Rect(
            round_i(x),
            round_i(y),
            round_i(w),
            round_i(h),
            color & 0x00FF_FFFF,
            filled,
        ));
    }

    pub fn points_pending(&mut self, pts: Vec<i32>, color: u32) {
        self.pending
            .push(Pending::Points(pts, color & 0x00FF_FFFF));
    }

    pub fn text_pending(
        &mut self,
        x: f64,
        y: f64,
        text: String,
        color: u32,
        font: Arc<FontData>,
        max_width: f64,
        wrap: bool,
    ) {
        self.pending.push(Pending::Text {
            x: round_i(x),
            y: round_i(y),
            text,
            color: color & 0x00FF_FFFF,
            font,
            max_width,
            wrap,
        });
    }

    fn raster_text(
        &mut self,
        rx: i32,
        ry: i32,
        text: &str,
        color: u32,
        font: &FontData,
        max_width: f64,
        wrap: bool,
    ) {
        let fw = font.width;
        let fh = font.height;
        let mut x_spacing: i32 = 0;
        let mut y_spacing: i32 = 0;
        let limit = if wrap { max_width } else { f64::INFINITY };
        for ch in text.chars() {
            if ch == '\n' {
                x_spacing = 0;
                y_spacing += fh;
                continue;
            }
            let key = ch.to_string();
            let glyph = font.charset.get(&key).unwrap_or(&font.error);
            if ((rx + x_spacing) as f64) + (fw as f64) > limit {
                x_spacing = 0;
                y_spacing += fh;
            }
            for (row, line) in glyph.iter().enumerate() {
                for (col, b) in line.bytes().enumerate() {
                    if b == b'#' {
                        self.put(
                            rx + x_spacing + col as i32,
                            ry + y_spacing + row as i32,
                            color,
                        );
                    }
                }
            }
            x_spacing += fw;
        }
    }

    /// Current canvas colour at 1-based (x, y) as 0xRRGGBB, or None when
    /// out of bounds / untouched (EMPTY).
    pub fn get_pixel(&self, x: i32, y: i32) -> Option<u32> {
        if x < 1 || y < 1 || x as u32 > self.width || y as u32 > self.height {
            return None;
        }
        let c = self.pixels[(y as usize - 1) * self.width as usize + (x as usize - 1)];
        if c == EMPTY {
            Some(self.back_color & 0x00FF_FFFF)
        } else {
            Some(c & 0x00FF_FFFF)
        }
    }

    pub fn update(&mut self) {
        self.update_flag = true;
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty() || self.update_flag
    }

    // ------------------------------------------------------------- raster ops

    /// Apply queued draw ops to the canvas without consuming update():
    /// used by getPixel so it observes pixels drawn earlier in the same tick.
    pub fn flush_pending(&mut self) {
        if !self.pending.is_empty() {
            self.apply_pending();
            self.pending_applied = true;
        }
    }

    fn apply_pending(&mut self) {
        let ops = std::mem::take(&mut self.pending);
        for op in ops {
            match op {
                Pending::Clear(color) => {
                    for p in self.pixels.iter_mut() {
                        *p = EMPTY;
                    }
                    self.back_color = color;
                    self.dirty.fill(true);
                    self.dirty_all = true;
                }
                Pending::Pixel(x, y, c) => self.put(x, y, c),
                Pending::Line(x0, y0, x1, y1, c) => self.raster_line(x0, y0, x1, y1, c),
                Pending::Circle(x, y, r, c, filled) => self.raster_circle(x, y, r, c, filled),
                Pending::Triangle(x1, y1, x2, y2, x3, y3, c, filled) => {
                    self.raster_triangle(x1, y1, x2, y2, x3, y3, c, filled)
                }
                Pending::Rect(x, y, w, h, c, filled) => self.raster_rect(x, y, w, h, c, filled),
                Pending::Points(pts, c) => self.raster_points(&pts, c),
                Pending::Text {
                    x,
                    y,
                    text,
                    color,
                    font,
                    max_width,
                    wrap,
                } => self.raster_text(x, y, &text, color, &font, max_width, wrap),
            }
        }
    }

    fn scaled_add(&mut self, x: i32, y: i32, sx: i32, sy: i32, color: u32) {
        if sx <= 0 || sy <= 0 {
            return;
        }
        let x_min = x.max(1).max(self.clip_x0);
        let y_min = y.max(1).max(self.clip_y0);
        let x_max = (x + sx - 1).min(self.width as i32).min(self.clip_x1);
        let y_max = (y + sy - 1).min(self.height as i32).min(self.clip_y1);
        if x_min > x_max || y_min > y_max {
            return;
        }
        self.mark_rect(x_min, y_min, x_max, y_max);
        let w = self.width as usize;
        for yy in y_min..=y_max {
            let base = (yy as usize - 1) * w;
            for xx in x_min..=x_max {
                self.pixels[base + (xx as usize - 1)] = color;
            }
        }
    }

    fn raster_line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: u32) {
        let dx = (x1 - x0).abs();
        let dy = (y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx - dy;
        loop {
            self.put(x0, y0, color);
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = err * 2;
            if e2 > -dy {
                err -= dy;
                x0 += sx;
            }
            if e2 < dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    fn raster_circle(&mut self, x: i32, y: i32, radius: i32, color: u32, filled: bool) {
        let mut f = 1 - radius;
        let mut ddf_x = 1;
        let mut ddf_y = -2 * radius;
        let mut cx = 0;
        let mut cy = radius;

        if filled {
            self.scaled_add(x - radius, y, radius * 2 + 1, 1, color);
        } else {
            self.put(x, y + radius, color);
            self.put(x, y - radius, color);
            self.put(x + radius, y, color);
            self.put(x - radius, y, color);
        }
        while cx < cy {
            if f >= 0 {
                cy -= 1;
                ddf_y += 2;
                f += ddf_y;
            }
            cx += 1;
            ddf_x += 2;
            f += ddf_x;
            if filled {
                self.scaled_add(x - cx, y + cy, cx * 2 + 1, 1, color);
                self.scaled_add(x - cy, y + cx, cy * 2 + 1, 1, color);
                self.scaled_add(x - cx, y - cy, cx * 2 + 1, 1, color);
                self.scaled_add(x - cy, y - cx, cy * 2 + 1, 1, color);
            } else {
                self.put(x + cx, y + cy, color);
                self.put(x - cx, y + cy, color);
                self.put(x + cx, y - cy, color);
                self.put(x - cx, y - cy, color);
                self.put(x + cy, y + cx, color);
                self.put(x - cy, y + cx, color);
                self.put(x + cy, y - cx, color);
                self.put(x - cy, y - cx, color);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn raster_triangle(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        x3: i32,
        y3: i32,
        color: u32,
        filled: bool,
    ) {
        self.raster_line(x1, y1, x2, y2, color);
        self.raster_line(x2, y2, x3, y3, color);
        self.raster_line(x3, y3, x1, y1, color);
        if !filled {
            return;
        }
        // Port of client drawTriangle scanline fill (points sorted by y).
        let mut pts = [(x1, y1), (x2, y2), (x3, y3)];
        pts.sort_by_key(|p| p.1);
        let (x0, y0) = pts[0];
        let (xa, ya) = pts[1];
        let (xb, yb) = pts[2];

        let mut scan = |y_start: i32, y_end: i32, ax: i32, ay: i32, bx: i32, by: i32| {
            let dy = by - ay;
            if dy == 0 {
                return;
            }
            let inv_slope_a = (bx - ax) as f64 / dy as f64;
            let dy2 = y_end - y_start;
            for i in 0..dy2 {
                let y = y_start + i;
                let xa = ax as f64 + inv_slope_a * (y - ay) as f64;
                let xb = x0 as f64 + ((xb - x0) as f64 / (yb - y0) as f64) * (y - y0) as f64;
                let (mut sx, mut ex) = (xa, xb);
                if sx > ex {
                    std::mem::swap(&mut sx, &mut ex);
                }
                let sx = (sx + 0.5).floor() as i32;
                let ex = (ex + 0.5).floor() as i32;
                for x in sx..=ex {
                    self.put(x, y, color);
                }
            }
        };

        if ya != y0 {
            scan(y0, ya, x0, y0, xa, ya);
        }
        if yb != ya {
            scan(ya, yb + 1, xa, ya, xb, yb);
        }
    }

    fn raster_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32, filled: bool) {
        if w == 1 && h == 1 {
            self.put(x, y, color);
            return;
        }
        if filled {
            self.scaled_add(x, y, w, h, color);
            return;
        }
        self.scaled_add(x, y, w, 1, color);
        self.scaled_add(x + w - 1, y + 1, 1, h - 2, color);
        self.scaled_add(x, y + 1, 1, h - 2, color);
        self.scaled_add(x, y + h - 1, w, 1, color);
    }

    fn raster_points(&mut self, flat: &[i32], color: u32) {
        // Ear clipping as in the client drawWithPoints (safety 1000).
        let count = flat.len() / 2;
        if count < 3 {
            return;
        }
        let px = |i: usize| flat[i * 2];
        let py = |i: usize| flat[i * 2 + 1];
        let mut area: f64 = 0.0;
        for i in 0..count {
            let j = (i + 1) % count;
            area += (px(i) * py(j) - px(j) * py(i)) as f64;
        }
        let is_ccw = area * 0.5 > 0.0;
        let mut indices: Vec<usize> = (0..count).collect();
        let mut safety = 0usize;
        let is_convex = |ax: f64, ay: f64, bx: f64, by: f64, cx: f64, cy: f64, ccw: bool| -> bool {
            let dx1 = bx - ax;
            let dy1 = by - ay;
            let dx2 = cx - bx;
            let dy2 = cy - by;
            ((dx1 * dy2 - dy1 * dx2) > 0.0) == ccw
        };
        let point_in_tri = |tx: f64,
                            ty: f64,
                            ax: f64,
                            ay: f64,
                            bx: f64,
                            by: f64,
                            cx: f64,
                            cy: f64|
         -> bool {
            let sign = |x1: f64, y1: f64, x2: f64, y2: f64, x3: f64, y3: f64| -> f64 {
                (x1 - x3) * (y2 - y3) - (x2 - x3) * (y1 - y3)
            };
            let b1 = sign(tx, ty, ax, ay, bx, by) < 0.0;
            let b2 = sign(tx, ty, bx, by, cx, cy) < 0.0;
            let b3 = sign(tx, ty, cx, cy, ax, ay) < 0.0;
            b1 == b2 && b2 == b3
        };

        while indices.len() >= 3 && safety < 1000 {
            safety += 1;
            let mut ear_found = false;
            let n = indices.len();
            for i in 0..n {
                let i_prev = indices[(i + n - 1) % n];
                let i_curr = indices[i];
                let i_next = indices[(i + 1) % n];
                let ax = px(i_prev) as f64;
                let ay = py(i_prev) as f64;
                let bx = px(i_curr) as f64;
                let by = py(i_curr) as f64;
                let cx = px(i_next) as f64;
                let cy = py(i_next) as f64;
                if is_convex(ax, ay, bx, by, cx, cy, is_ccw) {
                    let mut ear = true;
                    for &test in &indices {
                        if test != i_prev && test != i_curr && test != i_next {
                            if point_in_tri(px(test) as f64, py(test) as f64, ax, ay, bx, by, cx, cy) {
                                ear = false;
                                break;
                            }
                        }
                    }
                    if ear {
                        self.raster_triangle(
                            px(i_prev),
                            py(i_prev),
                            px(i_curr),
                            py(i_curr),
                            px(i_next),
                            py(i_next),
                            color,
                            true,
                        );
                        indices.remove(i);
                        ear_found = true;
                        break;
                    }
                }
            }
            if !ear_found {
                break;
            }
        }
    }

    // --------------------------------------------------------- scene & diff

    fn recompute_tile(&mut self, t: usize) {
        let tx = t % self.tiles_x;
        let ty = t / self.tiles_x;
        let rects = compute_tile_rects(
            &self.pixels,
            self.width as usize,
            self.height as usize,
            tx,
            ty,
            &mut self.visited_buf,
        );
        self.tile_rects[t] = rects;
    }

    fn merged_rects(&self) -> Vec<Rect> {
        let total: usize = self.tile_rects.iter().map(|v| v.len()).sum();
        let mut all: Vec<Rect> = Vec::with_capacity(total);
        for list in &self.tile_rects {
            all.extend_from_slice(list);
        }
        merge_rects(all)
    }

    /// Downsampled fallback for pathological scenes: renders the canvas as a
    /// mosaic of square blocks (nearest colour), doubling the block size until
    /// the rectangle count fits MAX_FINE_RECTS.
    fn coarse_rects(&self) -> Vec<Rect> {
        let w = self.width as usize;
        let h = self.height as usize;
        let mut bs = 2usize;
        loop {
            let mut out: Vec<Rect> = Vec::new();
            let mut by = 0usize;
            while by < h {
                let bh = (h - by).min(bs);
                let mut bx = 0usize;
                while bx < w {
                    let bw = (w - bx).min(bs);
                    let color = self.pixels[(by + bh / 2) * w + bx + bw / 2];
                    if color != EMPTY {
                        out.push(Rect {
                            x: (bx + 1) as u16,
                            y: (by + 1) as u16,
                            sx: bw as u16,
                            sy: bh as u16,
                            color,
                        });
                    }
                    bx += bs;
                }
                by += bs;
            }
            if out.len() <= max_fine_rects() || bs >= w.max(h).max(2) {
                return merge_rects(out);
            }
            bs *= 2;
        }
    }

    /// Full decomposition straight from pixels (used by tests).
    #[cfg(test)]
    fn decompose(&self) -> Vec<Rect> {
        let mut all: Vec<Rect> = Vec::new();
        let mut visited = vec![false; TILE * TILE];
        for ty in 0..self.tiles_y {
            for tx in 0..self.tiles_x {
                let r = compute_tile_rects(
                    &self.pixels,
                    self.width as usize,
                    self.height as usize,
                    tx,
                    ty,
                    &mut visited,
                );
                all.extend(r);
            }
        }
        merge_rects(all)
    }

    /// Writes an RGB24 frame (w x h) into a 1-based destination rectangle
    /// `(dx, dy, dw, dh)` on the canvas, scaling with nearest-neighbour and
    /// clipping to canvas bounds. Pending Lua draw ops are rasterized first so
    /// surrounding UI stays intact and only the video area is marked dirty.
    #[allow(clippy::too_many_arguments)]
    pub fn set_frame_rgb24_rect(
        &mut self,
        dx: u32,
        dy: u32,
        dw: u32,
        dh: u32,
        fw: u32,
        fh: u32,
        rgb: &[u8],
    ) {
        let cw = self.width as usize;
        let ch = self.height as usize;
        let fw_u = fw as usize;
        let fh_u = fh as usize;
        let dw_u = dw as usize;
        let dh_u = dh as usize;
        if cw == 0
            || ch == 0
            || fw_u == 0
            || fh_u == 0
            || dw_u == 0
            || dh_u == 0
            || rgb.len() < fw_u.saturating_mul(fh_u).saturating_mul(3)
        {
            return;
        }
        if !self.pending.is_empty() {
            self.apply_pending();
        }
        let x0 = dx.saturating_sub(1) as usize;
        let y0 = dy.saturating_sub(1) as usize;
        if x0 >= cw || y0 >= ch {
            return;
        }
        let copy_w = dw_u.min(cw - x0);
        let copy_h = dh_u.min(ch - y0);
        for ly in 0..copy_h {
            let sy = ly * fh_u / dh_u;
            let src_row = sy * fw_u * 3;
            let dst_row = (y0 + ly) * cw + x0;
            for lx in 0..copy_w {
                let sx = lx * fw_u / dw_u;
                let p = src_row + sx * 3;
                self.pixels[dst_row + lx] =
                    ((rgb[p] as u32) << 16) | ((rgb[p + 1] as u32) << 8) | rgb[p + 2] as u32;
            }
        }
        self.mark_rect(
            (x0 + 1) as i32,
            (y0 + 1) as i32,
            (x0 + copy_w) as i32,
            (y0 + copy_h) as i32,
        );
        self.pending_applied = true;
        self.update_flag = true;
    }

    /// Writes an RGB24 frame (w x h) across the full canvas and schedules a
    /// mirror commit. Used by the media player.
    pub fn set_frame_rgb24(&mut self, fw: u32, fh: u32, rgb: &[u8]) {
        self.set_frame_rgb24_rect(1, 1, self.width, self.height, fw, fh, rgb);
    }

    /// Commit pending work; returns binary op block for changed scene or None.
    pub fn commit(&mut self) -> Option<Vec<u8>> {
        if !self.update_flag {
            // Draw calls without update() stay pending (original semantics:
            // nothing is sent until update()).
            return None;
        }
        self.update_flag = false;
        if self.pending.is_empty() && !self.pending_applied {
            return None;
        }
        self.pending_applied = false;
        self.apply_pending();

        if !self.had_scene || self.dirty_all {
            for t in 0..self.tile_rects.len() {
                self.recompute_tile(t);
            }
            self.dirty.fill(false);
            self.dirty_all = false;
        } else {
            for t in 0..self.dirty.len() {
                if self.dirty[t] {
                    self.recompute_tile(t);
                    self.dirty[t] = false;
                }
            }
        }
        // Fine decomposition unless the scene is too complex (huge number of
        // tiny distinct-colour rects): then fall back to a coarse block mosaic
        // of at most MAX_FINE_RECTS rects.
        let total_tile_rects: usize = self.tile_rects.iter().map(|v| v.len()).sum();
        let rects = if total_tile_rects > max_fine_rects() * 8 {
            self.coarse_rects()
        } else {
            let merged = self.merged_rects();
            if merged.len() > max_fine_rects() {
                self.coarse_rects()
            } else {
                merged
            }
        };
        let mut recs: Vec<Op> = Vec::new();

        if !self.had_scene {
            recs.push(Op::ClearAll);
            recs.push(Op::BackColor(self.back_color));
            self.sent_back_color = self.back_color;
        } else if self.back_color != self.sent_back_color {
            recs.push(Op::BackColor(self.back_color));
            self.sent_back_color = self.back_color;
        }

        // Reuse effect ids only for exact same geometry (color updates in
        // place). Cross-geometry id reuse caused client-side artifacts
        // during window drags, so new geometry always gets a fresh id.
        let mut geom_map: HashMap<(u16, u16, u16, u16), (u32, u32)> = HashMap::new();
        for s in &self.sent {
            geom_map.insert(
                (s.rect.x, s.rect.y, s.rect.sx, s.rect.sy),
                (s.id, s.rect.color),
            );
        }
        let mut used: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let mut new_sent: Vec<SentRect> = Vec::with_capacity(rects.len());
        for r in &rects {
            let key = (r.x, r.y, r.sx, r.sy);
            if let Some(&(id, old_color)) = geom_map.get(&key) {
                if used.insert(id) {
                    new_sent.push(SentRect { id, rect: *r });
                    if old_color != r.color {
                        recs.push(Op::Upsert(id, *r));
                    }
                    continue;
                }
            }
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            new_sent.push(SentRect { id, rect: *r });
            recs.push(Op::Upsert(id, *r));
        }
        let new_ids: std::collections::HashSet<u32> = new_sent.iter().map(|s| s.id).collect();
        for s in &self.sent {
            if !new_ids.contains(&s.id) {
                recs.push(Op::Delete(s.id));
            }
        }

        self.sent = new_sent;
        self.had_scene = true;

        if recs.is_empty() {
            None
        } else {
            Some(encode_block(self.id, &recs))
        }
    }

    /// Full scene snapshot for a newly joined client / late sync.
    pub fn scene_block(&self) -> Vec<u8> {
        let mut recs = Vec::with_capacity(self.sent.len() + 1);
        recs.push(Op::ClearAll);
        recs.push(Op::BackColor(self.back_color));
        for s in &self.sent {
            recs.push(Op::Upsert(s.id, s.rect));
        }
        encode_block(self.id, &recs)
    }
}

/// Mirror-frame block format (little endian):
///   did u32, magic u32 ("FXCS" = 0x53435846), width u16, height u16,
///   flags u8, pad u8, rectCount u16, then rectCount rectangles.
///
/// flags bits:
///   bit0 = full snapshot
///   bit1 = raw payload pixels are RGB24 (3 bytes/px); clear = RGBA
///   bit2 = RLE-compressed payload (block-level pixel stream, see below)
///
/// Raw blocks (bit2 = 0) keep the original layout: for every rectangle
///   x u16, y u16, w u16, h u16, w*h*bpp raw pixel bytes (row-major).
///
/// RLE blocks (bit2 = 1) always encode RGB24 pixels: first all rectCount
/// rectangle headers (x, y, w, h u16 each), then one RLE stream covering the
/// rectangles in header order. Pixels are emitted row-major inside each rect
/// (y outer, x inner); the stream runs may span rect boundaries. A run is
///   count u16 LE (>= 1), R u8, G u8, B u8
/// The host only chooses RLE when the stream is smaller than the raw pixels.
pub const MIRROR_MAGIC: u32 = 0x5343_5846;
pub const MIRROR_FLAG_FULL: u8 = 1;
pub const MIRROR_FLAG_RGB24: u8 = 2;
pub const MIRROR_FLAG_RLE: u8 = 4;
const MIRROR_TILES_PER_BLOCK: usize = 8;
const MIRROR_RECTS_PER_BLOCK: usize = 8;
/// Soft cap for one mirror block's rectangle payload (headers + pixel bytes).
const MIRROR_BLOCK_PAYLOAD_MAX: usize = 128 * 1024;

#[inline]
fn mirror_final_color(px: u32, back: u32) -> u32 {
    if px == EMPTY {
        back & 0x00FF_FFFF
    } else {
        px & 0x00FF_FFFF
    }
}

/// Encode identical consecutive RGB24 pixels as runs of
/// `{count u16 LE, R u8, G u8, B u8}` (count in 1..=65535). Runs may span
/// concatenated rect buffers.
fn rle_encode_rgb24<'a, I: Iterator<Item = &'a [u8]>>(parts: I) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut cur: Option<([u8; 3], u16)> = None;
    let flush = |out: &mut Vec<u8>, c: [u8; 3], n: u16| {
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&c);
    };
    for part in parts {
        for px in part.chunks_exact(3) {
            let c = [px[0], px[1], px[2]];
            match cur {
                Some((pc, n)) if pc == c && n < u16::MAX => cur = Some((pc, n + 1)),
                Some((pc, n)) => {
                    flush(&mut out, pc, n);
                    cur = Some((c, 1));
                }
                None => cur = Some((c, 1)),
            }
        }
    }
    if let Some((pc, n)) = cur {
        flush(&mut out, pc, n);
    }
    out
}

/// Build one mirror block from RGB24 rectangles `(x, y, w, h, row-major RGB)`.
/// Chooses RLE (bit2) only if its stream is strictly smaller than raw pixels.
fn encode_mirror_block(
    did: u32,
    width: u16,
    height: u16,
    full: bool,
    rects: &[(u16, u16, u16, u16, Vec<u8>)],
) -> Vec<u8> {
    let raw_total: usize = rects.iter().map(|r| r.4.len()).sum();
    let runs = if rects.is_empty() {
        Vec::new()
    } else {
        rle_encode_rgb24(rects.iter().map(|r| r.4.as_slice()))
    };
    let use_rle = !rects.is_empty() && runs.len() < raw_total;
    let mut b = Vec::with_capacity(
        16 + rects.len() * 8 + if use_rle { runs.len() } else { raw_total },
    );
    b.extend_from_slice(&did.to_le_bytes());
    b.extend_from_slice(&MIRROR_MAGIC.to_le_bytes());
    b.extend_from_slice(&width.to_le_bytes());
    b.extend_from_slice(&height.to_le_bytes());
    let mut flags = MIRROR_FLAG_RGB24;
    if full {
        flags |= MIRROR_FLAG_FULL;
    }
    if use_rle {
        flags |= MIRROR_FLAG_RLE;
    }
    b.push(flags);
    b.push(0u8);
    b.extend_from_slice(&(rects.len() as u16).to_le_bytes());
    if use_rle {
        for (x, y, rw, rh, _) in rects {
            b.extend_from_slice(&x.to_le_bytes());
            b.extend_from_slice(&y.to_le_bytes());
            b.extend_from_slice(&rw.to_le_bytes());
            b.extend_from_slice(&rh.to_le_bytes());
        }
        b.extend_from_slice(&runs);
    } else {
        for (x, y, rw, rh, data) in rects {
            b.extend_from_slice(&x.to_le_bytes());
            b.extend_from_slice(&y.to_le_bytes());
            b.extend_from_slice(&rw.to_le_bytes());
            b.extend_from_slice(&rh.to_le_bytes());
            b.extend_from_slice(data);
        }
    }
    b
}

impl Display {
    fn mirror_encode_tiles(&self, tiles: &[usize], full: bool) -> Vec<Vec<u8>> {
        let w = self.width as usize;
        let h = self.height as usize;
        let mut out: Vec<Vec<u8>> = Vec::new();
        for chunk in tiles.chunks(MIRROR_TILES_PER_BLOCK) {
            let mut rects: Vec<(u16, u16, u16, u16, Vec<u8>)> = Vec::with_capacity(chunk.len());
            for &t in chunk {
                let tx = t % self.tiles_x;
                let ty = t / self.tiles_x;
                let x0 = tx * TILE;
                let y0 = ty * TILE;
                if x0 >= w || y0 >= h {
                    continue;
                }
                let tw = (w - x0).min(TILE);
                let th = (h - y0).min(TILE);
                let mut data: Vec<u8> = Vec::with_capacity(tw * th * 3);
                for yy in 0..th {
                    let row = (y0 + yy) * w + x0;
                    for xx in 0..tw {
                        let c = mirror_final_color(self.pixels[row + xx], self.back_color);
                        data.push(((c >> 16) & 0xFF) as u8);
                        data.push(((c >> 8) & 0xFF) as u8);
                        data.push((c & 0xFF) as u8);
                    }
                }
                rects.push((x0 as u16, y0 as u16, tw as u16, th as u16, data));
            }
            out.push(encode_mirror_block(
                self.id,
                self.width as u16,
                self.height as u16,
                full,
                &rects,
            ));
        }
        out
    }

    /// Encode arbitrary rectangles as mirror blocks. Each rectangle is
    /// `(x0, y0, w, h)` in 0-based canvas pixels; `full` sets flags bit0.
    /// Payload is RGB24 raw (bit1) or RLE (bit2), whichever is smaller per
    /// block. Rectangles are grouped up to `MIRROR_RECTS_PER_BLOCK` per block
    /// and `MIRROR_BLOCK_PAYLOAD_MAX` raw payload bytes.
    pub fn mirror_encode_rects(
        &self,
        rects: &[(u32, u32, u32, u32)],
        full: bool,
    ) -> Vec<Vec<u8>> {
        let w = self.width as usize;
        let h = self.height as usize;
        // Clamp to the canvas so out-of-range rects cannot panic.
        let valid: Vec<(usize, usize, usize, usize)> = rects
            .iter()
            .filter_map(|&(rx, ry, rw, rh)| {
                let x0 = rx as usize;
                let y0 = ry as usize;
                if x0 >= w || y0 >= h || rw == 0 || rh == 0 {
                    return None;
                }
                let rw = (rw as usize).min(w - x0);
                let rh = (rh as usize).min(h - y0);
                Some((x0, y0, rw, rh))
            })
            .collect();
        let mut out: Vec<Vec<u8>> = Vec::new();
        let mut i = 0usize;
        while i < valid.len() {
            let mut end = i;
            let mut payload = 0usize;
            while end < valid.len() && end - i < MIRROR_RECTS_PER_BLOCK {
                let (_, _, rw, rh) = valid[end];
                let bytes = 8 + rw * rh * 3;
                if end > i && payload + bytes > MIRROR_BLOCK_PAYLOAD_MAX {
                    break;
                }
                payload += bytes;
                end += 1;
            }
            let chunk = &valid[i..end];
            let mut blk_rects: Vec<(u16, u16, u16, u16, Vec<u8>)> =
                Vec::with_capacity(chunk.len());
            for &(x0, y0, rw, rh) in chunk {
                let mut data: Vec<u8> = Vec::with_capacity(rw * rh * 3);
                for yy in 0..rh {
                    let row = (y0 + yy) * w + x0;
                    for xx in 0..rw {
                        let c = mirror_final_color(self.pixels[row + xx], self.back_color);
                        data.push(((c >> 16) & 0xFF) as u8);
                        data.push(((c >> 8) & 0xFF) as u8);
                        data.push((c & 0xFF) as u8);
                    }
                }
                blk_rects.push((x0 as u16, y0 as u16, rw as u16, rh as u16, data));
            }
            out.push(encode_mirror_block(
                self.id,
                self.width as u16,
                self.height as u16,
                full,
                &blk_rects,
            ));
            i = end;
        }
        out
    }

    /// Commit pending work in mirror mode: returns raster diff blocks.
    /// Full tiles are sent on the first frame; later frames contain tight
    /// bounding boxes of changed pixels within each dirty tile.
    pub fn commit_mirror_blocks(&mut self) -> Vec<Vec<u8>> {
        if !self.update_flag {
            return Vec::new();
        }
        self.update_flag = false;
        if self.pending.is_empty() && !self.pending_applied {
            return Vec::new();
        }
        self.pending_applied = false;
        self.apply_pending();
        let w = self.width as usize;
        let h = self.height as usize;
        let npix = w * h;
        if self.sent_raster.len() != npix {
            self.sent_raster = vec![0xFFFF_FFFFu32; npix];
        }
        let ntiles = self.dirty.len();
        let first = !self.had_scene;
        if first {
            // First frame: client has nothing, so send every tile in full.
            for y in 0..h {
                let row = y * w;
                for x in 0..w {
                    self.sent_raster[row + x] =
                        mirror_final_color(self.pixels[row + x], self.back_color);
                }
            }
            let all: Vec<usize> = (0..ntiles).collect();
            self.dirty.fill(false);
            self.dirty_all = false;
            self.had_scene = true;
            return self.mirror_encode_tiles(&all, true);
        }
        let mut rects: Vec<(u32, u32, u32, u32)> = Vec::new();
        for t in 0..ntiles {
            if !self.dirty_all && !self.dirty[t] {
                continue;
            }
            let tx = t % self.tiles_x;
            let ty = t / self.tiles_x;
            let x0 = tx * TILE;
            let y0 = ty * TILE;
            if x0 >= w || y0 >= h {
                continue;
            }
            let tw = (w - x0).min(TILE);
            let th = (h - y0).min(TILE);
            let mut min_x = tw;
            let mut min_y = th;
            let mut max_x = 0usize;
            let mut max_y = 0usize;
            let mut changed = false;
            for yy in 0..th {
                let row = (y0 + yy) * w + x0;
                for xx in 0..tw {
                    let c = mirror_final_color(self.pixels[row + xx], self.back_color);
                    if c != self.sent_raster[row + xx] {
                        changed = true;
                        if xx < min_x {
                            min_x = xx;
                        }
                        if xx > max_x {
                            max_x = xx;
                        }
                        if yy < min_y {
                            min_y = yy;
                        }
                        if yy > max_y {
                            max_y = yy;
                        }
                    }
                }
            }
            if changed {
                for yy in 0..th {
                    let row = (y0 + yy) * w + x0;
                    for xx in 0..tw {
                        self.sent_raster[row + xx] =
                            mirror_final_color(self.pixels[row + xx], self.back_color);
                    }
                }
                rects.push((
                    (x0 + min_x) as u32,
                    (y0 + min_y) as u32,
                    (max_x - min_x + 1) as u32,
                    (max_y - min_y + 1) as u32,
                ));
            }
        }
        self.dirty.fill(false);
        self.dirty_all = false;
        self.had_scene = true;
        if rects.is_empty() {
            return Vec::new();
        }
        self.mirror_encode_rects(&rects, false)
    }

    /// Full mirror snapshot (all tiles) for a late joiner / resync request.
    pub fn scene_blocks(&self) -> Vec<Vec<u8>> {
        let all: Vec<usize> = (0..self.dirty.len()).collect();
        self.mirror_encode_tiles(&all, true)
    }
}

enum Op {
    Upsert(u32, Rect),
    Delete(u32),
    ClearAll,
    BackColor(u32),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(block: &[u8]) -> (u32, Vec<(u8, u32, Option<Rect>, u32)>) {
        let did = u32::from_le_bytes(block[0..4].try_into().unwrap());
        let count = u32::from_le_bytes(block[4..8].try_into().unwrap());
        let mut pos = 8usize;
        let mut out = Vec::new();
        for _ in 0..count {
            let op = block[pos];
            pos += 1;
            match op {
                1 => {
                    let id = u32::from_le_bytes(block[pos..pos + 4].try_into().unwrap());
                    let x = u16::from_le_bytes(block[pos + 4..pos + 6].try_into().unwrap());
                    let y = u16::from_le_bytes(block[pos + 6..pos + 8].try_into().unwrap());
                    let sx = u16::from_le_bytes(block[pos + 8..pos + 10].try_into().unwrap());
                    let sy = u16::from_le_bytes(block[pos + 10..pos + 12].try_into().unwrap());
                    let color = u32::from_le_bytes(block[pos + 12..pos + 16].try_into().unwrap());
                    pos += 16;
                    out.push((1, id, Some(Rect { x, y, sx, sy, color }), 0));
                }
                2 => {
                    let id = u32::from_le_bytes(block[pos..pos + 4].try_into().unwrap());
                    pos += 4;
                    out.push((2, id, None, 0));
                }
                3 => out.push((3, 0, None, 0)),
                4 => {
                    let c = u32::from_le_bytes(block[pos..pos + 4].try_into().unwrap());
                    pos += 4;
                    out.push((4, 0, None, c));
                }
                _ => panic!("bad op"),
            }
        }
        assert_eq!(pos, block.len());
        (did, out)
    }

    fn simulate(disp: &mut Display, frames: usize) {
        let w = disp.width as i32;
        let h = disp.height as i32;
        let mut client: HashMap<u32, Rect> = HashMap::new();
        let mut rng: u64 = 0x12345678;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for f in 0..frames {
            // draw some random rectangles, including wallpaper gradients
            disp.pending.clear();
            if f % 10 == 0 {
                disp.clear(0x112233);
            }
            for band in 0..8 {
                let y = 1 + band * (h / 8);
                let color: u32 = 0x200000 + (band as u32) * 0x040404;
                disp.rect_pending(1.0, y as f64, (w - 1) as f64, (h / 8) as f64, color, true);
            }
            for _ in 0..5 {
                let x = 1 + (next() % (w as u64)) as i32;
                let y = 1 + (next() % (h as u64)) as i32;
                let ww = 1 + (next() % (40)) as i32;
                let hh = 1 + (next() % (40)) as i32;
                let c = (next() & 0xFFFFFF) as u32;
                disp.rect_pending(x as f64, y as f64, ww as f64, hh as f64, c, (next() & 1) == 0);
            }
            disp.update();
            if let Some(block) = disp.commit() {
                let (_, ops) = decode(&block);
                for (op, id, rc, color) in ops {
                    match op {
                        1 => {
                            client.insert(id, rc.unwrap());
                        }
                        2 => {
                            client.remove(&id);
                        }
                        3 => client.clear(),
                        4 => {
                            disp.sent_back_color = color;
                        }
                        _ => {}
                    }
                }
            }
            // verify simulated client scene == decompose canvas
            let expect = disp.decompose();
            let mut got: Vec<Rect> = client.values().cloned().collect();
            got.sort_by_key(|r| (r.x, r.y, r.sx, r.sy, r.color));
            let mut exp = expect;
            exp.sort_by_key(|r| (r.x, r.y, r.sx, r.sy, r.color));
            assert_eq!(got, exp, "frame {}", f);
        }
    }

    #[test]
    fn coarse_fallback_caps_rect_count() {
        set_max_fine_rects(2500);
        let mut d = Display::new(9, 256, 256);
        let mut rng: u64 = 0x9E3779B97F4A7C15;
        for p in d.pixels.iter_mut() {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            *p = (rng & 0xFFFFFF) as u32;
        }
        d.update_flag = true;
        d.pending.push(Pending::Pixel(1.0 as i32, 1.0 as i32, 0x123456));
        let block = d.commit().expect("block");
        let (_, ops) = decode(&block);
        let upserts = ops.iter().filter(|o| o.0 == 1).count();
        assert!(upserts > 0 && upserts <= max_fine_rects(), "upserts={}", upserts);
        // client simulation must equal the coarse scene that was sent
        let mut client: HashMap<u32, Rect> = HashMap::new();
        for (op, id, rc, _) in ops {
            match op {
                1 => {
                    client.insert(id, rc.unwrap());
                }
                2 => {
                    client.remove(&id);
                }
                3 => client.clear(),
                _ => {}
            }
        }
        assert_eq!(client.len(), upserts);
        // now draw a tiny normal scene: must switch back to exact pixels
        d.clear(0x000000);
        d.rect_pending(1.0, 1.0, 10.0, 10.0, 0xFF0000, true);
        d.update();
        let block = d.commit().expect("block2");
        let (_, ops) = decode(&block);
        let upserts2: Vec<_> = ops.iter().filter(|o| o.0 == 1).collect();
        assert_eq!(upserts2.len(), 1, "expected one merged rect, got {:?}", upserts2);
        assert_eq!(upserts2[0].2.unwrap().sx, 10);
        set_max_fine_rects(100000);
    }

    #[test]
    fn diff_sim_various_sizes() {
        for (w, h) in [(64u32, 64u32), (256, 256), (1024, 1024)] {
            let mut d = Display::new(7, w, h);
            d.update_flag = true;
            simulate(&mut d, 40);
        }
    }
}

/// Greedy decomposition of one 64x64 tile (rectangle coordinates are
/// 1-based, absolute in display space).
fn compute_tile_rects(
    pixels: &[u32],
    w: usize,
    h: usize,
    tx: usize,
    ty: usize,
    visited: &mut [bool],
) -> Vec<Rect> {
    let x0 = tx * TILE;
    let y0 = ty * TILE;
    let tw = (w - x0).min(TILE);
    let th = (h - y0).min(TILE);
    for i in 0..tw * th {
        visited[i] = false;
    }
    let mut out = Vec::new();
    for ly in 0..th {
        for lx in 0..tw {
            let vidx = ly * tw + lx;
            if visited[vidx] {
                continue;
            }
            let pidx = (y0 + ly) * w + x0 + lx;
            let color = pixels[pidx];
            if color == EMPTY {
                continue;
            }
            let mut sx = 1usize;
            while lx + sx < tw {
                let vi = ly * tw + lx + sx;
                if visited[vi] || pixels[(y0 + ly) * w + x0 + lx + sx] != color {
                    break;
                }
                sx += 1;
            }
            let mut sy = 1usize;
            'grow: while ly + sy < th {
                let vrow = (ly + sy) * tw + lx;
                let prow = (y0 + ly + sy) * w + x0 + lx;
                for i in 0..sx {
                    if visited[vrow + i] || pixels[prow + i] != color {
                        break 'grow;
                    }
                }
                sy += 1;
            }
            for yy in ly..ly + sy {
                let vrow = yy * tw + lx;
                for xx in 0..sx {
                    visited[vrow + xx] = true;
                }
            }
            out.push(Rect {
                x: (x0 + lx + 1) as u16,
                y: (y0 + ly + 1) as u16,
                sx: sx as u16,
                sy: sy as u16,
                color,
            });
        }
    }
    out
}

/// Merge adjacent same-colour rects across tile boundaries: first along X
/// (same y/sy/colour, contiguous x), then along Y (same x/sx/colour,
/// contiguous y). This removes tile seams and dramatically cuts the number of
/// client effects for wide bands, panels and wallpapers. Deterministic for a
/// given tile set (same input -> same output), so incremental tile updates
/// produce stable ids for everything that did not change.
fn merge_rects(mut all: Vec<Rect>) -> Vec<Rect> {
    if all.is_empty() {
        return all;
    }
    all.sort_unstable_by_key(|r| (r.y, r.sy, r.color, r.x));
    let mut h: Vec<Rect> = Vec::with_capacity(all.len());
    for r in all {
        if let Some(p) = h.last_mut() {
            if p.y == r.y
                && p.sy == r.sy
                && p.color == r.color
                && p.x as u32 + p.sx as u32 == r.x as u32
            {
                p.sx += r.sx;
                continue;
            }
        }
        h.push(r);
    }
    h.sort_unstable_by_key(|r| (r.x, r.sx, r.color, r.y));
    let mut v: Vec<Rect> = Vec::with_capacity(h.len());
    for r in h {
        if let Some(p) = v.last_mut() {
            if p.x == r.x
                && p.sx == r.sx
                && p.color == r.color
                && p.y as u32 + p.sy as u32 == r.y as u32
            {
                p.sy += r.sy;
                continue;
            }
        }
        v.push(r);
    }
    v
}

fn encode_block(did: u32, recs: &[Op]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + recs.len() * 17);
    out.extend_from_slice(&did.to_le_bytes());
    out.extend_from_slice(&(recs.len() as u32).to_le_bytes());
    for r in recs {
        match *r {
            Op::Upsert(id, rc) => {
                out.push(1);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&rc.x.to_le_bytes());
                out.extend_from_slice(&rc.y.to_le_bytes());
                out.extend_from_slice(&rc.sx.to_le_bytes());
                out.extend_from_slice(&rc.sy.to_le_bytes());
                out.extend_from_slice(&(rc.color & 0x00FF_FFFF).to_le_bytes());
            }
            Op::Delete(id) => {
                out.push(2);
                out.extend_from_slice(&id.to_le_bytes());
            }
            Op::ClearAll => out.push(3),
            Op::BackColor(c) => {
                out.push(4);
                out.extend_from_slice(&(c & 0x00FF_FFFF).to_le_bytes());
            }
        }
    }
    out
}

#[cfg(test)]
mod mirror_tests {
    use super::*;

    /// Decodes a mirror block into raw per-rect pixel data (RGB24 for RLE and
    /// for bit1 raw blocks, whatever the block carried otherwise).
    fn decode_mirror(block: &[u8]) -> (u32, u16, u16, u8, Vec<(u16, u16, u16, u16, Vec<u8>)>) {
        let did = u32::from_le_bytes(block[0..4].try_into().unwrap());
        let magic = u32::from_le_bytes(block[4..8].try_into().unwrap());
        assert_eq!(magic, MIRROR_MAGIC);
        let w = u16::from_le_bytes(block[8..10].try_into().unwrap());
        let h = u16::from_le_bytes(block[10..12].try_into().unwrap());
        let flags = block[12];
        assert_eq!(block[13], 0);
        let n = u16::from_le_bytes(block[14..16].try_into().unwrap()) as usize;
        let mut pos = 16usize;
        let mut rects = Vec::new();
        if flags & MIRROR_FLAG_RLE != 0 {
            assert!(flags & MIRROR_FLAG_RGB24 != 0, "RLE payload is RGB24");
            let mut headers = Vec::with_capacity(n);
            for _ in 0..n {
                let x = u16::from_le_bytes(block[pos..pos + 2].try_into().unwrap());
                let y = u16::from_le_bytes(block[pos + 2..pos + 4].try_into().unwrap());
                let rw = u16::from_le_bytes(block[pos + 4..pos + 6].try_into().unwrap());
                let rh = u16::from_le_bytes(block[pos + 6..pos + 8].try_into().unwrap());
                pos += 8;
                headers.push((x, y, rw, rh));
            }
            let mut bufs: Vec<Vec<u8>> = headers
                .iter()
                .map(|&(_, _, rw, rh)| Vec::with_capacity(rw as usize * rh as usize * 3))
                .collect();
            let mut ri = 0usize;
            let mut rem = headers
                .first()
                .map(|&(_, _, rw, rh)| rw as usize * rh as usize)
                .unwrap_or(0);
            while pos < block.len() {
                assert!(pos + 5 <= block.len(), "truncated RLE run");
                let count = u16::from_le_bytes(block[pos..pos + 2].try_into().unwrap());
                let rgb = [block[pos + 2], block[pos + 3], block[pos + 4]];
                pos += 5;
                assert!(count >= 1, "zero RLE count");
                let mut left = count as usize;
                while left > 0 {
                    assert!(ri < headers.len(), "RLE stream overflow");
                    let take = left.min(rem);
                    for _ in 0..take {
                        bufs[ri].extend_from_slice(&rgb);
                    }
                    rem -= take;
                    left -= take;
                    if rem == 0 {
                        ri += 1;
                        rem = headers
                            .get(ri)
                            .map(|&(_, _, rw, rh)| rw as usize * rh as usize)
                            .unwrap_or(0);
                    }
                }
            }
            assert_eq!(pos, block.len());
            for (i, &(x, y, rw, rh)) in headers.iter().enumerate() {
                assert_eq!(bufs[i].len(), rw as usize * rh as usize * 3, "RLE underflow");
                rects.push((x, y, rw, rh, std::mem::take(&mut bufs[i])));
            }
        } else {
            let bpp = if flags & MIRROR_FLAG_RGB24 != 0 { 3 } else { 4 };
            for _ in 0..n {
                let x = u16::from_le_bytes(block[pos..pos + 2].try_into().unwrap());
                let y = u16::from_le_bytes(block[pos + 2..pos + 4].try_into().unwrap());
                let rw = u16::from_le_bytes(block[pos + 4..pos + 6].try_into().unwrap());
                let rh = u16::from_le_bytes(block[pos + 6..pos + 8].try_into().unwrap());
                pos += 8;
                let nb = rw as usize * rh as usize * bpp;
                let data = block[pos..pos + nb].to_vec();
                pos += nb;
                rects.push((x, y, rw, rh, data));
            }
            assert_eq!(pos, block.len());
        }
        (did, w, h, flags, rects)
    }

    fn rgb(data: &[u8], rw: usize, x: usize, y: usize) -> [u8; 3] {
        let o = (y * rw + x) * 3;
        [data[o], data[o + 1], data[o + 2]]
    }

    #[test]
    fn mirror_blocks_encode_full_and_delta() {
        let mut d = Display::new(7, 256, 192);
        d.set_mirror(true);
        d.clear(0x112233);
        d.rect_pending(1.0, 1.0, 4.0, 4.0, 0x00FF00, true);
        d.update();
        let blocks = d.commit_mirror_blocks();
        // 4x3 = 12 tiles, 8 tiles per block -> 2 blocks
        assert_eq!(blocks.len(), 2);
        let b = &blocks[0];
        assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 7);
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()), MIRROR_MAGIC);
        assert_eq!(u16::from_le_bytes(b[8..10].try_into().unwrap()), 256);
        assert_eq!(u16::from_le_bytes(b[10..12].try_into().unwrap()), 192);
        assert_eq!(b[12] & 1, 1);
        assert_eq!(u16::from_le_bytes(b[14..16].try_into().unwrap()), 8);
        // Full frame of solid tiles compresses with RLE (bit2).
        let (did2, w2, h2, flags, rects) = decode_mirror(b);
        assert_eq!((did2, w2, h2), (7, 256, 192));
        assert_eq!(flags & MIRROR_FLAG_FULL, 1);
        assert_eq!(flags & MIRROR_FLAG_RGB24, 2);
        assert_eq!(flags & MIRROR_FLAG_RLE, MIRROR_FLAG_RLE);
        assert_eq!(u16::from_le_bytes(b[14..16].try_into().unwrap()), 8);
        assert_eq!(rects.len(), 8);
        assert_eq!((rects[0].0, rects[0].1, rects[0].2, rects[0].3), (0, 0, 64, 64));
        assert_eq!(rgb(&rects[0].4, 64, 0, 0), [0, 255, 0]);
        assert_eq!(rgb(&rects[0].4, 64, 3, 3), [0, 255, 0]);
        assert_eq!(rgb(&rects[0].4, 64, 4, 4), [0x11, 0x22, 0x33]);
        // 8 solid tiles except the first tile's 4x4 patch: 8 runs total.
        assert_eq!(b.len(), 16 + 8 * 8 + 8 * 5);
        assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 7);
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()), MIRROR_MAGIC);
        assert_eq!(u16::from_le_bytes(b[8..10].try_into().unwrap()), 256);
        assert_eq!(u16::from_le_bytes(b[10..12].try_into().unwrap()), 192);

        // single pixel change -> only its tile, tight 1x1 bbox, delta flag clear
        d.pixel_pending(65.0, 65.0, 0xFF0000);
        d.update();
        let blocks2 = d.commit_mirror_blocks();
        assert_eq!(blocks2.len(), 1);
        let b2 = &blocks2[0];
        assert_eq!(b2[12] & 1, 0);
        assert_eq!(b2[12] & 2, 2);
        assert_eq!(b2[12] & MIRROR_FLAG_RLE, 0);
        assert_eq!(u16::from_le_bytes(b2[14..16].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(b2[16..18].try_into().unwrap()), 64);
        assert_eq!(u16::from_le_bytes(b2[18..20].try_into().unwrap()), 64);
        assert_eq!(u16::from_le_bytes(b2[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(b2[22..24].try_into().unwrap()), 1);
        assert_eq!(b2.len(), 27);
        assert_eq!(&b2[24..27], &[255, 0, 0]);

        // repeated update with same pixels but another identical draw -> no change
        d.clear(0x112233);
        d.rect_pending(1.0, 1.0, 4.0, 4.0, 0x00FF00, true);
        d.pixel_pending(65.0, 65.0, 0xFF0000);
        d.update();
        assert!(d.commit_mirror_blocks().is_empty());

        // full snapshot always covers every tile
        assert_eq!(d.scene_blocks().len(), 2);
    }

    #[test]
    fn mirror_delta_tight_bboxes_multiple_tiles() {
        let mut d = Display::new(11, 128, 128);
        d.set_mirror(true);
        d.clear(0x112233);
        d.update();
        // First frame: full snapshot of all 4 tiles.
        let full = d.commit_mirror_blocks();
        assert_eq!(full.len(), 1);
        let (_, _, _, flags, rects) = decode_mirror(&full[0]);
        assert_eq!(flags & 1, 1);
        assert_eq!(flags & 2, 2);
        assert_eq!(rects.len(), 4);
        let geom: Vec<_> = rects.iter().map(|r| (r.0, r.1, r.2, r.3)).collect();
        assert_eq!(
            geom,
            vec![(0, 0, 64, 64), (64, 0, 64, 64), (0, 64, 64, 64), (64, 64, 64, 64)]
        );
        assert_eq!(rgb(&rects[0].4, 64, 0, 0), [0x11, 0x22, 0x33]);
        assert_eq!(rgb(&rects[3].4, 64, 63, 63), [0x11, 0x22, 0x33]);

        // Scattered pixels: two corners in the same tile, two in another tile
        // and one in a third tile.
        d.pixel_pending(1.0, 1.0, 0xFF0000);
        d.pixel_pending(63.0, 63.0, 0x00FF00);
        d.pixel_pending(70.0, 10.0, 0x0000FF);
        d.pixel_pending(69.0, 20.0, 0xFF00FF);
        d.pixel_pending(100.0, 100.0, 0x00FFFF);
        d.update();
        let blocks = d.commit_mirror_blocks();
        assert_eq!(blocks.len(), 1);
        let (did, w, h, flags, rects) = decode_mirror(&blocks[0]);
        assert_eq!((did, w, h), (11, 128, 128));
        assert_eq!(flags & 1, 0);
        assert_eq!(flags & 2, 2);
        let geom: Vec<_> = rects.iter().map(|r| (r.0, r.1, r.2, r.3)).collect();
        assert_eq!(geom, vec![(0, 0, 63, 63), (68, 9, 2, 11), (99, 99, 1, 1)]);
        // tile (0,0): bbox (0,0)-(62,62); only the two corners changed.
        let (_, _, rw, _, data) = &rects[0];
        assert_eq!(rgb(data, *rw as usize, 0, 0), [255, 0, 0]);
        assert_eq!(rgb(data, *rw as usize, 62, 62), [0, 255, 0]);
        assert_eq!(rgb(data, *rw as usize, 62, 0), [0x11, 0x22, 0x33]);
        // tile (1,0): bbox (68,9)-(69,19) holds blue and magenta.
        let (_, _, rw, _, data) = &rects[1];
        assert_eq!(rgb(data, *rw as usize, 0, 0), [0x11, 0x22, 0x33]);
        assert_eq!(rgb(data, *rw as usize, 1, 0), [0, 0, 255]);
        assert_eq!(rgb(data, *rw as usize, 0, 10), [255, 0, 255]);
        // tile (1,1): 1x1 cyan.
        assert_eq!(rects[2].4.as_slice(), &[0, 255, 255]);

        // No changes -> no blocks.
        d.update();
        assert!(d.commit_mirror_blocks().is_empty());

        // Clear back to the same back colour: dirty_all rescans every tile and
        // emits tight rects over the previously painted pixels (now reverted
        // to the back colour).
        d.clear(0x112233);
        d.update();
        let cleared = d.commit_mirror_blocks();
        assert_eq!(cleared.len(), 1);
        let (_, _, _, flags, rects) = decode_mirror(&cleared[0]);
        assert_eq!(flags & 1, 0);
        assert_eq!(flags & 2, 2);
        let geom: Vec<_> = rects.iter().map(|r| (r.0, r.1, r.2, r.3)).collect();
        assert_eq!(geom, vec![(0, 0, 63, 63), (68, 9, 2, 11), (99, 99, 1, 1)]);
        assert_eq!(rgb(&rects[0].4, 63, 0, 0), [0x11, 0x22, 0x33]);
        assert_eq!(rgb(&rects[1].4, 2, 1, 0), [0x11, 0x22, 0x33]);
        assert_eq!(rects[2].4.as_slice(), &[0x11, 0x22, 0x33]);
    }

    #[test]
    fn mirror_delta_rects_group_into_blocks() {
        let mut d = Display::new(12, 640, 64); // 10 tiles wide
        d.set_mirror(true);
        d.clear(0);
        d.update();
        let full = d.commit_mirror_blocks();
        assert_eq!(full.len(), 2); // 8 + 2 tiles
        for tx in 0..10u32 {
            d.pixel_pending((tx * 64 + 5) as f64, 7.0, 0xFF0000);
            d.update();
        }
        let blocks = d.commit_mirror_blocks();
        assert_eq!(blocks.len(), 2);
        let r0 = decode_mirror(&blocks[0]);
        let r1 = decode_mirror(&blocks[1]);
        assert_eq!((r0.4.len(), r1.4.len()), (8, 2));
        for (i, (x, y, rw, rh, data)) in r0.4.iter().chain(r1.4.iter()).enumerate() {
            assert_eq!((*x, *y, *rw, *rh), (i as u16 * 64 + 4, 6, 1, 1));
            assert_eq!(data.as_slice(), &[255, 0, 0]);
        }
    }

    #[test]
    fn mirror_rle_solid_rect_compresses_to_one_run() {
        let mut d = Display::new(21, 128, 128);
        d.set_mirror(true);
        d.clear(0xABCDEF);
        d.update();
        let _ = d.commit_mirror_blocks();
        // Large solid rect: 100x80 px = 24000 raw bytes -> 16 + 8 + 5 bytes.
        let blocks = d.mirror_encode_rects(&[(7, 9, 100, 80)], true);
        assert_eq!(blocks.len(), 1);
        let b = &blocks[0];
        assert_eq!(b.len(), 16 + 8 + 5);
        assert_eq!(b[12] & MIRROR_FLAG_FULL, MIRROR_FLAG_FULL);
        assert_eq!(b[12] & MIRROR_FLAG_RGB24, MIRROR_FLAG_RGB24);
        assert_eq!(b[12] & MIRROR_FLAG_RLE, MIRROR_FLAG_RLE);
        // run right after the rect header: count 8000, colour 0xABCDEF
        let p = 16 + 8;
        assert_eq!(u16::from_le_bytes(b[p..p + 2].try_into().unwrap()), 8000);
        assert_eq!(&b[p + 2..p + 5], &[0xAB, 0xCD, 0xEF]);
        let (did, w, h, flags, rects) = decode_mirror(b);
        assert_eq!((did, w, h), (21, 128, 128));
        assert_eq!(flags & 7, 7);
        assert_eq!(rects.len(), 1);
        assert_eq!((rects[0].0, rects[0].1, rects[0].2, rects[0].3), (7, 9, 100, 80));
        assert_eq!(rects[0].4.len(), 100 * 80 * 3);
        for px in rects[0].4.chunks_exact(3) {
            assert_eq!(px, &[0xAB, 0xCD, 0xEF]);
        }
        // Full-frame solid 64x64 tile also stays a single run.
        let mut d2 = Display::new(22, 64, 64);
        d2.set_mirror(true);
        d2.clear(0x102030);
        d2.update();
        let full = d2.commit_mirror_blocks();
        assert_eq!(full.len(), 1);
        assert_eq!(full[0].len(), 16 + 8 + 5);
        assert_eq!(full[0][12] & 7, 7);
        let (_, _, _, _, rects) = decode_mirror(&full[0]);
        assert_eq!(rects[0].4.len(), 64 * 64 * 3);
        assert_eq!(&rects[0].4[..3], &[0x10, 0x20, 0x30]);
    }

    #[test]
    fn mirror_rle_roundtrip_patterns_and_raw_fallback() {
        let mut d = Display::new(23, 128, 128);
        // 8x8 solid colour blocks: RLE-friendly (8 runs per row, 512 runs total).
        let mut seed: u32 = 0xC0FFEE;
        for by in 0..8usize {
            for bx in 0..8usize {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let c = seed & 0x00FF_FFFF;
                for y in 0..16usize {
                    for x in 0..16usize {
                        // write via pixels directly: x/y are 0-based canvas
                        d.pixels[(by * 16 + y) * 128 + bx * 16 + x] = c;
                    }
                }
            }
        }
        let blocks = d.mirror_encode_rects(&[(0, 0, 128, 128)], false);
        assert_eq!(blocks.len(), 1);
        let b = &blocks[0];
        assert_eq!(b[12] & MIRROR_FLAG_FULL, 0);
        assert_eq!(b[12] & MIRROR_FLAG_RGB24, MIRROR_FLAG_RGB24);
        assert_eq!(b[12] & MIRROR_FLAG_RLE, MIRROR_FLAG_RLE);
        assert!(b.len() < 16 + 8 + 128 * 128 * 3);
        let (_, _, _, _, rects) = decode_mirror(b);
        assert_eq!(rects.len(), 1);
        let data = &rects[0].4;
        for y in 0..128usize {
            for x in 0..128usize {
                let exp = mirror_final_color(d.pixels[y * 128 + x], d.back_color);
                let o = (y * 128 + x) * 3;
                assert_eq!(
                    [data[o], data[o + 1], data[o + 2]],
                    [(exp >> 16) as u8, (exp >> 8) as u8, exp as u8],
                    "pixel ({},{})",
                    x,
                    y
                );
            }
        }

        // Random pixels: RLE is larger, so the block must stay raw RGB24.
        let mut rng: u64 = 0x1234_5678_9ABC_DEF0;
        for p in d.pixels.iter_mut() {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            *p = (rng as u32) & 0x00FF_FFFF;
        }
        let rects_in = [(3u32, 5u32, 70u32, 40u32), (80, 90, 33, 21)];
        let blocks = d.mirror_encode_rects(&rects_in, true);
        assert_eq!(blocks.len(), 1);
        let b = &blocks[0];
        assert_eq!(b[12] & MIRROR_FLAG_FULL, MIRROR_FLAG_FULL);
        assert_eq!(b[12] & MIRROR_FLAG_RGB24, MIRROR_FLAG_RGB24);
        assert_eq!(b[12] & MIRROR_FLAG_RLE, 0);
        let raw_total: usize = rects_in.iter().map(|r| (r.2 * r.3 * 3) as usize).sum();
        assert_eq!(b.len(), 16 + 8 * rects_in.len() + raw_total);
        let (_, _, _, _, rects) = decode_mirror(b);
        assert_eq!(rects.len(), 2);
        for (i, r) in rects_in.iter().enumerate() {
            let (rx, ry, rw, rh) = (r.0 as usize, r.1 as usize, r.2 as usize, r.3 as usize);
            assert_eq!((rects[i].0 as usize, rects[i].1 as usize, rects[i].2 as usize, rects[i].3 as usize), (rx, ry, rw, rh));
            for y in 0..rh {
                for x in 0..rw {
                    let exp = mirror_final_color(d.pixels[(ry + y) * 128 + rx + x], d.back_color);
                    let o = (y * rw + x) * 3;
                    let got = &rects[i].4[o..o + 3];
                    assert_eq!(
                        got,
                        &[(exp >> 16) as u8, (exp >> 8) as u8, exp as u8],
                        "rect {} pixel ({},{})",
                        i,
                        x,
                        y
                    );
                }
            }
        }
    }

    #[test]
    fn mirror_rle_run_spans_rect_boundaries_and_max_count() {
        let mut d = Display::new(24, 256, 256);
        for p in d.pixels.iter_mut() {
            *p = 0x445566;
        }
        // Two adjacent same-colour rects: 32 px total -> one run spanning both.
        let blocks = d.mirror_encode_rects(&[(0, 0, 4, 4), (4, 0, 4, 4)], false);
        assert_eq!(blocks.len(), 1);
        let b = &blocks[0];
        assert_eq!(b[12] & MIRROR_FLAG_RLE, MIRROR_FLAG_RLE);
        assert_eq!(b.len(), 16 + 2 * 8 + 5);
        let p = 16 + 2 * 8;
        assert_eq!(u16::from_le_bytes(b[p..p + 2].try_into().unwrap()), 32);
        let (_, _, _, _, rects) = decode_mirror(b);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].4.len(), 4 * 4 * 3);
        assert_eq!(rects[1].4.len(), 4 * 4 * 3);

        // More than 65535 identical pixels: run splits into count 65535 + rest.
        let mut big = Display::new(25, 300, 300);
        for p in big.pixels.iter_mut() {
            *p = 0x778899;
        }
        let blocks = big.mirror_encode_rects(&[(0, 0, 300, 300)], false);
        assert_eq!(blocks.len(), 1);
        let b = &blocks[0];
        let p = 16 + 8;
        assert_eq!(u16::from_le_bytes(b[p..p + 2].try_into().unwrap()), 65535);
        assert_eq!(
            u16::from_le_bytes(b[p + 5..p + 7].try_into().unwrap()),
            (90000u32 - 65535) as u16
        );
        let (_, _, _, flags, rects) = decode_mirror(b);
        assert_eq!(flags & MIRROR_FLAG_RLE, MIRROR_FLAG_RLE);
        assert_eq!(rects[0].4.len(), 300 * 300 * 3);
        assert!(rects[0].4.chunks_exact(3).all(|px| px == [0x77, 0x88, 0x99]));
    }

    #[test]
    fn set_frame_rgb24_rect_preserves_surroundings_and_tight_delta() {
        let mut d = Display::new(30, 128, 128);
        d.set_mirror(true);
        d.clear(0x112233);
        d.pixel_pending(5.0, 5.0, 0x00FF00);
        d.pixel_pending(120.0, 120.0, 0x0000FF);
        d.update();
        let initial = d.commit_mirror_blocks();
        assert!(!initial.is_empty());

        // Queue a pending Lua op without update() before writing a sub-rect frame.
        d.pixel_pending(2.0, 2.0, 0xABCDEF);
        let red_rgb: Vec<u8> = std::iter::repeat([0xFFu8, 0x00, 0x00])
            .take(16 * 12)
            .flatten()
            .collect();
        d.set_frame_rgb24_rect(33, 33, 32, 24, 16, 12, &red_rgb);

        assert_eq!(d.get_pixel(2, 2), Some(0xABCDEF));
        assert_eq!(d.get_pixel(5, 5), Some(0x00FF00));
        assert_eq!(d.get_pixel(120, 120), Some(0x0000FF));
        assert_eq!(d.get_pixel(32, 33), Some(0x112233));
        assert_eq!(d.get_pixel(65, 33), Some(0x112233));
        assert_eq!(d.get_pixel(33, 33), Some(0xFF0000));
        assert_eq!(d.get_pixel(64, 56), Some(0xFF0000));
        assert_eq!(d.get_pixel(33, 57), Some(0x112233));
        let blocks1 = d.commit_mirror_blocks();
        assert!(!blocks1.is_empty());

        // Second frame with no Lua ops: delta must cover only the video rect (32, 32, 32, 24).
        let blue_rgb: Vec<u8> = std::iter::repeat([0x00u8, 0x00, 0xFF])
            .take(16 * 12)
            .flatten()
            .collect();
        d.set_frame_rgb24_rect(33, 33, 32, 24, 16, 12, &blue_rgb);
        let blocks2 = d.commit_mirror_blocks();
        assert_eq!(blocks2.len(), 1);
        let (_, _, _, flags, rects) = decode_mirror(&blocks2[0]);
        assert_eq!(flags & MIRROR_FLAG_FULL, 0);
        assert_eq!(rects.len(), 1);
        assert_eq!((rects[0].0, rects[0].1, rects[0].2, rects[0].3), (32, 32, 32, 24));
        assert_eq!(rgb(&rects[0].4, 32, 0, 0), [0, 0, 255]);
        assert_eq!(rgb(&rects[0].4, 32, 31, 23), [0, 0, 255]);

        // Clipping past bottom-right edge must not panic or touch pixels outside (120..=128, 120..=128).
        let green_rgb: Vec<u8> = std::iter::repeat([0x00u8, 0xFF, 0x00])
            .take(4 * 4)
            .flatten()
            .collect();
        d.set_frame_rgb24_rect(120, 120, 20, 20, 4, 4, &green_rgb);
        assert_eq!(d.get_pixel(119, 120), Some(0x112233));
        assert_eq!(d.get_pixel(120, 119), Some(0x112233));
        assert_eq!(d.get_pixel(120, 120), Some(0x00FF00));
        assert_eq!(d.get_pixel(128, 128), Some(0x00FF00));
        let blocks3 = d.commit_mirror_blocks();
        assert_eq!(blocks3.len(), 1);
        let (_, _, _, flags3, rects3) = decode_mirror(&blocks3[0]);
        assert_eq!(flags3 & MIRROR_FLAG_FULL, 0);
        assert_eq!(rects3.len(), 1);
        assert_eq!((rects3[0].0, rects3[0].1, rects3[0].2, rects3[0].3), (119, 119, 9, 9));
    }
}
