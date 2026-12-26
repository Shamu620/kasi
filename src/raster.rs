//! Draws the interface on the processor, without a graphics driver (which alone costs 50-100 MB).
//! It stays fast by redrawing only the strips of the window that changed since the last frame.
use egui::{Color32, Pos2, TextureId, epaint};
use std::collections::HashMap;

/// Height of a strip, in pixels.
pub const BAND: usize = 24;

struct Tex {
    w: usize,
    h: usize,
    px: Vec<Color32>,
}
#[derive(Default)]
pub struct Raster {
    tex: HashMap<TextureId, Tex>,
    bands: Vec<u64>,
    size: (usize, usize),
    stale: bool,
}

/// Premultiplied colour over an opaque 0RGB pixel.
#[inline(always)]
fn over(d: u32, s: u32, a: u32) -> u32 {
    let inv = 256 - (a + (a >> 7));
    let rb = ((d & 0x00ff_00ff) * inv >> 8) & 0x00ff_00ff;
    let g = ((d & 0x0000_ff00) * inv >> 8) & 0x0000_ff00;
    s + rb + g
}
#[inline(always)]
fn mul(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}
#[inline(always)]
fn pack(c: [u32; 4]) -> u32 {
    c[0] << 16 | c[1] << 8 | c[2]
}
#[inline(always)]
fn tint(v: [u32; 4], t: Color32) -> [u32; 4] {
    [mul(v[0], t.r() as u32), mul(v[1], t.g() as u32), mul(v[2], t.b() as u32), mul(v[3], t.a() as u32)]
}
fn rgba(c: Color32) -> [u32; 4] {
    [c.r() as u32, c.g() as u32, c.b() as u32, c.a() as u32]
}
fn fill(row: &mut [u32], c: [u32; 4]) {
    let (s, a) = (pack(c), c[3]);
    if a == 255 {
        row.fill(s);
    } else if a > 0 || s > 0 {
        for d in row {
            *d = over(*d, s, a);
        }
    }
}
impl Tex {
    fn at(&self, x: i64, y: i64) -> Color32 {
        let x = x.clamp(0, self.w as i64 - 1) as usize;
        let y = y.clamp(0, self.h as i64 - 1) as usize;
        self.px[y * self.w + x]
    }
    /// Smooth sample at texel coordinates (texel centres at .5).
    fn sample(&self, u: f32, v: f32) -> Color32 {
        let (u, v) = (u - 0.5, v - 0.5);
        let (x, y) = (u.floor(), v.floor());
        let (fx, fy) = (u - x, v - y);
        let (x, y) = (x as i64, y as i64);
        let snap = |f: f32| if f < 0.004 { 0.0 } else if f > 0.996 { 1.0 } else { f };
        let (fx, fy) = (snap(fx), snap(fy));
        if (fx == 0.0 || fx == 1.0) && (fy == 0.0 || fy == 1.0) {
            return self.at(x + fx as i64, y + fy as i64);
        }
        let (a, b, c, d) = (self.at(x, y), self.at(x + 1, y), self.at(x, y + 1), self.at(x + 1, y + 1));
        let m = |i: usize| {
            let f = |c: Color32| c.to_array()[i] as f32;
            ((f(a) * (1.0 - fx) + f(b) * fx) * (1.0 - fy) + (f(c) * (1.0 - fx) + f(d) * fx) * fy + 0.5) as u8
        };
        Color32::from_rgba_premultiplied(m(0), m(1), m(2), m(3))
    }
}

struct Canvas<'a> {
    buf: &'a mut [u32],
    w: usize,
    dirty: &'a [bool],
    /// Clip: x0, y0, x1, y1 in pixels.
    clip: [i64; 4],
}
impl Canvas<'_> {
    fn rows(&self, y0: i64, y1: i64) -> impl Iterator<Item = i64> + use<'_> {
        (y0.max(self.clip[1])..y1.min(self.clip[3])).filter(|y| self.dirty[*y as usize / BAND])
    }
}

impl Raster {
    pub fn textures(&mut self, set: Vec<(TextureId, epaint::ImageDelta)>) {
        for (id, d) in set {
            let egui::ImageData::Color(img) = d.image;
            let [w, h] = img.resolution();
            match (d.pos, self.tex.get_mut(&id)) {
                (Some([x, y]), Some(t)) if x + w <= t.w && y + h <= t.h => {
                    // New glyphs land in unused space, so nothing already on screen changes.
                    for r in 0..h {
                        t.px[(y + r) * t.w + x..][..w].copy_from_slice(&img.pixels()[r * w..][..w]);
                    }
                }
                (None, _) => {
                    let grown = self.tex.get(&id).is_some_and(|t| t.w == w && t.h <= h && t.px[..] == img.pixels()[..t.px.len()]);
                    let px = img.pixels().to_vec();
                    self.tex.insert(id, Tex { w, h, px });
                    self.stale |= !grown;
                }
                _ => self.stale = true,
            }
        }
    }
    pub fn free<'a>(&mut self, ids: impl IntoIterator<Item = &'a TextureId>) {
        for i in ids {
            self.tex.remove(i);
        }
    }

    /// Bring `buf` (which must still hold the previous frame, unless `full`) up to date.
    /// Returns the rows that changed.
    pub fn paint(&mut self, buf: &mut [u32], w: usize, h: usize, ppp: f32, prims: &[egui::ClippedPrimitive], back: Color32, full: bool) -> Vec<(usize, usize)> {
        assert_eq!(buf.len(), w * h);
        let n = h.div_ceil(BAND);
        // Give each strip a fingerprint of everything drawn in it.
        const K: u64 = 0x9E37_79B9_7F4A_7C15;
        let mix = |h: u64, v: u64| (h ^ v).wrapping_mul(K).rotate_left(29);
        let mut now = vec![mix(1, back.to_array().iter().fold(0, |a, c| a << 8 | *c as u64)); n];
        let mut vh: Vec<u64> = vec![];
        let clip_of = |r: &egui::Rect| {
            let f = |v: f32, m: usize| (v * ppp).round().clamp(0.0, m as f32) as i64;
            [f(r.min.x, w), f(r.min.y, h), f(r.max.x, w), f(r.max.y, h)]
        };
        for p in prims {
            let epaint::Primitive::Mesh(m) = &p.primitive else { continue };
            let c = clip_of(&p.clip_rect);
            if c[0] >= c[2] || c[1] >= c[3] {
                continue;
            }
            let base = c.iter().fold(0, |a, v| mix(a, *v as u64));
            vh.clear();
            vh.extend(m.vertices.iter().map(|v| {
                let col = u32::from_le_bytes(v.color.to_array()) as u64;
                let a = mix((v.pos.x.to_bits() as u64) << 32 | v.pos.y.to_bits() as u64, col);
                mix(a, (v.uv.x.to_bits() as u64) << 32 | v.uv.y.to_bits() as u64)
            }));
            for t in m.indices.chunks_exact(3) {
                let v = [t[0] as usize, t[1] as usize, t[2] as usize];
                let ys = v.map(|i| m.vertices[i].pos.y * ppp);
                let lo = (ys[0].min(ys[1]).min(ys[2]).floor() as i64 - 1).max(c[1]);
                let hi = (ys[0].max(ys[1]).max(ys[2]).ceil() as i64 + 1).min(c[3]);
                if lo >= hi {
                    continue;
                }
                let x = mix(mix(mix(base, vh[v[0]]), vh[v[1]]), vh[v[2]]);
                for b in &mut now[lo as usize / BAND..=(hi as usize - 1) / BAND] {
                    *b = mix(*b, x);
                }
            }
        }
        let all = full || self.stale || self.size != (w, h) || self.bands.len() != n;
        let dirty: Vec<bool> = (0..n).map(|i| all || self.bands[i] != now[i]).collect();
        (self.bands, self.size, self.stale) = (now, (w, h), false);

        let mut out: Vec<(usize, usize)> = vec![];
        for (i, _) in dirty.iter().enumerate().filter(|d| *d.1) {
            let (a, b) = (i * BAND, ((i + 1) * BAND).min(h));
            buf[a * w..b * w].fill(pack(rgba(back)));
            match out.last_mut() {
                Some(l) if l.1 == a => l.1 = b,
                _ => out.push((a, b)),
            }
        }
        if out.is_empty() {
            return out;
        }
        for p in prims {
            let epaint::Primitive::Mesh(m) = &p.primitive else { continue };
            let clip = clip_of(&p.clip_rect);
            let Some(tex) = self.tex.get(&m.texture_id) else { continue };
            if clip[0] >= clip[2] || clip[1] >= clip[3] {
                continue;
            }
            let mut c = Canvas { buf: &mut *buf, w, dirty: &dirty, clip };
            let ix = &m.indices;
            let mut i = 0;
            while i + 3 <= ix.len() {
                // Most of the interface is upright rectangles made of two triangles.
                if i + 6 <= ix.len() && ix[i + 3] == ix[i + 2] && ix[i + 4] == ix[i + 1] {
                    let q = [ix[i], ix[i + 1], ix[i + 2], ix[i + 5]].map(|k| &m.vertices[k as usize]);
                    if upright(q) {
                        rect(&mut c, tex, q, ppp);
                        i += 6;
                        continue;
                    }
                }
                triangle(&mut c, tex, [ix[i], ix[i + 1], ix[i + 2]].map(|k| &m.vertices[k as usize]), ppp);
                i += 3;
            }
        }
        out
    }
}

type V = epaint::Vertex;
fn upright(q: [&V; 4]) -> bool {
    let [a, b, c, d] = q;
    let same = |f: fn(&V) -> Pos2| {
        let (a, b, c, d) = (f(a), f(b), f(c), f(d));
        a.y == b.y && c.y == d.y && a.x == c.x && b.x == d.x
    };
    a.color == b.color && a.color == c.color && a.color == d.color && a.pos.x <= b.pos.x && a.pos.y <= c.pos.y && same(|v| v.pos) && same(|v| v.uv)
}
/// Pixels whose centre lies in a..b, on the same 1/256 grid the triangles use.
fn span(a: f32, b: f32, ppp: f32) -> (i64, i64) {
    let f = |v: f32| (fix(v, ppp) - 128).div_euclid(256) + i64::from((fix(v, ppp) - 128).rem_euclid(256) > 0);
    (f(a), f(b))
}
fn fix(v: f32, ppp: f32) -> i64 {
    ((v * ppp).clamp(-1e6, 1e6) * 256.0).round() as i64
}

fn rect(c: &mut Canvas, t: &Tex, [a, b, d, _]: [&V; 4], ppp: f32) {
    let (x0, x1) = span(a.pos.x, b.pos.x, ppp);
    let (y0, y1) = span(a.pos.y, d.pos.y, ppp);
    let (l, r) = (x0.max(c.clip[0]), x1.min(c.clip[2]));
    if l >= r {
        return;
    }
    let col = rgba(a.color);
    let rows: Vec<i64> = c.rows(y0, y1).collect();
    if a.uv == b.uv && a.uv == d.uv {
        let col = tint(col, t.sample(a.uv.x * t.w as f32, a.uv.y * t.h as f32));
        for y in rows {
            fill(&mut c.buf[y as usize * c.w..][l as usize..r as usize], col);
        }
        return;
    }
    // Texel position at the first pixel centre, and the step per pixel.
    let (pw, ph) = ((b.pos.x - a.pos.x) * ppp, (d.pos.y - a.pos.y) * ppp);
    let (du, dv) = ((b.uv.x - a.uv.x) * t.w as f32 / pw, (d.uv.y - a.uv.y) * t.h as f32 / ph);
    let u0 = a.uv.x * t.w as f32 + (l as f32 + 0.5 - a.pos.x * ppp) * du;
    let v0 = a.uv.y * t.h as f32 + (0.5 - a.pos.y * ppp) * dv;
    let exact = |v: f32| (v - v.round()).abs() < 0.01;
    let copy = (du - 1.0).abs() < 1e-3 && (dv - 1.0).abs() < 1e-3 && exact(u0 - 0.5);
    for y in rows {
        let v = v0 + y as f32 * dv;
        let row = &mut c.buf[y as usize * c.w..][l as usize..r as usize];
        let ty = (v - 0.5).round() as i64;
        let tx = (u0 - 0.5).round() as i64;
        if copy && exact(v - 0.5) && tx >= 0 && ty >= 0 && ty < t.h as i64 && tx + (r - l) <= t.w as i64 {
            // Text: one texel per pixel.
            let src = &t.px[ty as usize * t.w + tx as usize..][..row.len()];
            for (d, s) in row.iter_mut().zip(src) {
                if s.a() != 0 {
                    let k = tint(col, *s);
                    *d = over(*d, pack(k), k[3]);
                }
            }
        } else {
            for (k, d) in row.iter_mut().enumerate() {
                let s = tint(col, t.sample(u0 + k as f32 * du, v));
                *d = over(*d, pack(s), s[3]);
            }
        }
    }
}

fn triangle(c: &mut Canvas, t: &Tex, v: [&V; 3], ppp: f32) {
    let p = v.map(|v| (fix(v.pos.x, ppp), fix(v.pos.y, ppp)));
    let area = |p: &[(i64, i64); 3]| (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[1].1 - p[0].1) * (p[2].0 - p[0].0);
    let ar = area(&p);
    if ar == 0 {
        return;
    }
    let (p, v) = if ar < 0 { ([p[0], p[2], p[1]], [v[0], v[2], v[1]]) } else { (p, v) };
    let ar = ar.abs() as f64;
    let y0 = (p.iter().map(|q| q.1).min().unwrap() - 128).div_euclid(256);
    let y1 = (p.iter().map(|q| q.1).max().unwrap() - 128).div_euclid(256) + 2;

    let flat_uv = v[0].uv == v[1].uv && v[0].uv == v[2].uv;
    let flat = flat_uv && v[0].color == v[1].color && v[0].color == v[2].color;
    let still = t.sample(v[0].uv.x * t.w as f32, v[0].uv.y * t.h as f32);
    // Values change evenly across a triangle: value = base + x * sx + y * sy.
    let plane = |f: &dyn Fn(&V) -> f32| -> (f64, f64, f64) {
        let (a, b, d) = (f(v[0]) as f64, f(v[1]) as f64, f(v[2]) as f64);
        let q = |i: usize| (p[i].0 as f64, p[i].1 as f64);
        let (e1, e2) = ((q(1).0 - q(0).0, q(1).1 - q(0).1), (q(2).0 - q(0).0, q(2).1 - q(0).1));
        let sx = ((b - a) * e2.1 - (d - a) * e1.1) / ar;
        let sy = ((d - a) * e1.0 - (b - a) * e2.0) / ar;
        (a + (128.0 - q(0).0) * sx + (128.0 - q(0).1) * sy, sx * 256.0, sy * 256.0)
    };
    let cols: [(f64, f64, f64); 4] = if flat { Default::default() } else { std::array::from_fn(|k| plane(&|v| v.color.to_array()[k] as f32)) };
    let (pu, pv) = if flat_uv { Default::default() } else { (plane(&|v| v.uv.x * t.w as f32), plane(&|v| v.uv.y * t.h as f32)) };
    let solid = tint(rgba(v[0].color), still);

    let rows: Vec<i64> = c.rows(y0, y1).collect();
    for y in rows {
        let py = y * 256 + 128;
        let (mut l, mut r) = (c.clip[0], c.clip[2]);
        for i in 0..3 {
            let (a, b) = (p[i], p[(i + 1) % 3]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            // A pixel exactly on a shared edge belongs to one triangle only (the "top-left" rule).
            let own = dy < 0 || (dy == 0 && dx > 0);
            let rhs = dx * (py - a.1) - dy * (128 - a.0) - i64::from(!own);
            let k = dy * 256;
            if k > 0 {
                r = r.min(rhs.div_euclid(k) + 1);
            } else if k < 0 {
                l = l.max(-rhs.div_euclid(-k));
            } else if rhs < 0 {
                r = l;
            }
        }
        if l >= r {
            continue;
        }
        let row = &mut c.buf[y as usize * c.w..][l as usize..r as usize];
        if flat {
            fill(row, solid);
            continue;
        }
        let at = |q: (f64, f64, f64)| (q.0 + l as f64 * q.1 + y as f64 * q.2) as f32;
        let (base, step) = (cols.map(at), cols.map(|q| q.1 as f32));
        let (u, vv) = (at(pu), at(pv));
        for (k, d) in row.iter_mut().enumerate() {
            let k = k as f32;
            let col: [u32; 4] = std::array::from_fn(|j| (base[j] + k * step[j] + 0.5).clamp(0.0, 255.0) as u32);
            let tx = if flat_uv { still } else { t.sample(u + k * pu.1 as f32, vv + k * pv.1 as f32) };
            let s = if tx == Color32::WHITE { col } else { tint(col, tx) };
            // Rounding must never make a colour stronger than its own opacity.
            let a = s[3];
            *d = over(*d, pack([s[0].min(a), s[1].min(a), s[2].min(a), a]), a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, epaint::Mesh, pos2, vec2};
    struct Rng(u64);
    impl Rng {
        fn f(&mut self, m: f32) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % 100_000) as f32 / 100_000.0 * m
        }
    }
    fn raster() -> Raster {
        let mut r = Raster::default();
        let img = egui::ColorImage::filled([4, 4], Color32::WHITE);
        r.textures(vec![(TextureId::default(), epaint::ImageDelta::full(img, Default::default()))]);
        r
    }
    fn prim(m: Mesh, clip: Rect) -> egui::ClippedPrimitive {
        egui::ClippedPrimitive { clip_rect: clip, primitive: epaint::Primitive::Mesh(m) }
    }
    fn vert(p: Pos2, c: Color32) -> V {
        V { pos: p, uv: pos2(0.5, 0.5), color: c }
    }
    const ALL: Rect = Rect { min: Pos2::ZERO, max: Pos2 { x: 200.0, y: 200.0 } };

    #[test]
    fn neighbours_neither_overlap_nor_leave_gaps() {
        // Half-transparent triangles around a point: every pixel inside must be covered exactly once.
        let mut rng = Rng(5);
        for _ in 0..200 {
            let mid = pos2(40.0 + rng.f(100.0), 40.0 + rng.f(100.0));
            let mut m = Mesh::default();
            let col = Color32::from_rgba_premultiplied(100, 100, 100, 128);
            m.vertices.push(vert(mid, col));
            for (x, y) in [(10., 10.), (100.5, 10.), (190., 10.), (190., 90.3), (190., 190.), (70.7, 190.), (10., 190.), (10., 55.5)] {
                m.vertices.push(vert(pos2(x, y), col));
            }
            for i in 0..8 {
                m.indices.extend([0, 1 + i, 1 + (i + 1) % 8]);
            }
            let mut buf = vec![0; 200 * 200];
            raster().paint(&mut buf, 200, 200, 1.0, &[prim(m, ALL)], Color32::BLACK, true);
            for y in 0..200 {
                for x in 0..200 {
                    let inside = (10..190).contains(&x) && (10..190).contains(&y);
                    assert_eq!(buf[y * 200 + x], if inside { 0x646464 } else { 0 }, "{x},{y} mid {mid:?}");
                }
            }
        }
    }
    #[test]
    fn rectangles_match_triangles() {
        let mut rng = Rng(9);
        for _ in 0..300 {
            let r = Rect::from_min_size(pos2(rng.f(150.0), rng.f(150.0)), vec2(rng.f(60.0), rng.f(60.0)));
            let c = Color32::from_rgba_premultiplied(90, 60, 30, 200);
            let ppp = 0.75 + rng.f(1.5);
            let mut a = Mesh::default();
            a.add_colored_rect(r, c);
            a.vertices.iter_mut().for_each(|v| v.uv = pos2(0.5, 0.5));
            let mut b = a.clone();
            b.indices = vec![0, 1, 3, 0, 3, 2];
            let draw = |m: Mesh| {
                let mut buf = vec![0; 200 * 200];
                raster().paint(&mut buf, 200, 200, ppp, &[prim(m, ALL)], Color32::BLACK, true);
                buf
            };
            assert!(draw(a) == draw(b), "{r:?} {ppp}");
        }
    }
    #[test]
    fn partial_redraws_equal_full_ones() {
        let mut rng = Rng(3);
        let mut keep = raster();
        let mut shown = vec![0; 200 * 200];
        let mut prims: Vec<egui::ClippedPrimitive> = vec![];
        for step in 0..600 {
            if prims.len() > 14 || (rng.f(1.0) < 0.35 && !prims.is_empty()) {
                let k = rng.f(prims.len() as f32) as usize;
                prims.remove(k);
            } else {
                let mut m = Mesh::default();
                for i in 0..6 {
                    let a = rng.f(255.0);
                    let c = Color32::from_rgba_premultiplied(rng.f(a) as u8, rng.f(a) as u8, rng.f(a) as u8, a as u8);
                    m.vertices.push(vert(pos2(rng.f(240.0) - 20.0, rng.f(240.0) - 20.0), c));
                    m.indices.push(i);
                }
                prims.push(prim(m, Rect::from_min_size(pos2(rng.f(100.0), rng.f(100.0)), vec2(rng.f(150.0), rng.f(150.0)))));
            }
            keep.paint(&mut shown, 200, 200, 1.0, &prims, Color32::from_gray(20), false);
            let mut fresh = vec![0; 200 * 200];
            raster().paint(&mut fresh, 200, 200, 1.0, &prims, Color32::from_gray(20), true);
            assert!(shown == fresh, "step {step}");
        }
        assert!(keep.paint(&mut shown, 200, 200, 1.0, &prims, Color32::from_gray(20), false).is_empty(), "nothing changed, nothing redrawn");
    }
}
