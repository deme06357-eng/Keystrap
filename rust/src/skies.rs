use crate::crypto_zip::{decode_any_image_rgba, encode_png_rgba, resize_rgba};
use crate::log;
use crate::paths::SKIES_DIR;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_SKY: &str = "default";
const FACES: [&str; 6] = ["bk", "dn", "ft", "lf", "rt", "up"];
const FACE_SIZE: usize = 1024;
const RETIRED: [&str; 2] = ["anime-sunset", "vaporwave"];

#[derive(Clone, Copy)]
struct Rgb {
    r: f64,
    g: f64,
    b: f64,
}

impl Rgb {
    fn new(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b }
    }
    fn hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 255) as f64 / 255.0,
            g: ((hex >> 8) & 255) as f64 / 255.0,
            b: (hex & 255) as f64 / 255.0,
        }
    }
    fn mix(a: Rgb, b: Rgb, t: f64) -> Self {
        let t = clamp(t);
        Self {
            r: a.r + (b.r - a.r) * t,
            g: a.g + (b.g - a.g) * t,
            b: a.b + (b.b - a.b) * t,
        }
    }
    fn add(self, o: Rgb, k: f64) -> Self {
        Self {
            r: self.r + o.r * k,
            g: self.g + o.g * k,
            b: self.b + o.b * k,
        }
    }
}

fn clamp(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

fn smooth(a: f64, b: f64, v: f64) -> f64 {
    let t = clamp((v - a) / (b - a));
    t * t * (3.0 - 2.0 * t)
}

fn ramp(t: f64, at: &[f64], hex: &[u32]) -> Rgb {
    if t <= at[0] {
        return Rgb::hex(hex[0]);
    }
    for i in 1..at.len() {
        if t <= at[i] {
            return Rgb::mix(
                Rgb::hex(hex[i - 1]),
                Rgb::hex(hex[i]),
                (t - at[i - 1]) / (at[i] - at[i - 1]),
            );
        }
    }
    Rgb::hex(hex[hex.len() - 1])
}

fn hash3(x: f64, y: f64, z: f64) -> f64 {
    let h = (x * 127.1 + y * 311.7 + z * 74.7).sin() * 43758.5453;
    h - h.floor()
}

fn noise3(x: f64, y: f64, z: f64) -> f64 {
    let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
    let (mut tx, mut ty, mut tz) = (x - fx, y - fy, z - fz);
    tx = tx * tx * (3.0 - 2.0 * tx);
    ty = ty * ty * (3.0 - 2.0 * ty);
    tz = tz * tz * (3.0 - 2.0 * tz);
    let h = |a: f64, b: f64, c: f64| hash3(fx + a, fy + b, fz + c);
    let x00 = h(0.0, 0.0, 0.0) + (h(1.0, 0.0, 0.0) - h(0.0, 0.0, 0.0)) * tx;
    let x10 = h(0.0, 1.0, 0.0) + (h(1.0, 1.0, 0.0) - h(0.0, 1.0, 0.0)) * tx;
    let x01 = h(0.0, 0.0, 1.0) + (h(1.0, 0.0, 1.0) - h(0.0, 0.0, 1.0)) * tx;
    let x11 = h(0.0, 1.0, 1.0) + (h(1.0, 1.0, 1.0) - h(0.0, 1.0, 1.0)) * tx;
    let y0 = x00 + (x10 - x00) * ty;
    let y1 = x01 + (x11 - x01) * ty;
    y0 + (y1 - y0) * tz
}

fn angle(x: f64, y: f64, z: f64, ax: f64, ay: f64, az: f64) -> f64 {
    let len = (ax * ax + ay * ay + az * az).sqrt();
    ((x * ax + y * ay + z * az) / len).clamp(-1.0, 1.0).acos()
}

fn galaxy_night(x: f64, y: f64, z: f64, star: f64) -> Rgb {
    let mut c = if y >= 0.0 {
        ramp(
            y,
            &[0.0, 0.18, 0.5, 1.0],
            &[0x2a1d5c, 0x1b1342, 0x0d0a26, 0x05040f],
        )
    } else {
        ramp(-y, &[0.0, 0.3], &[0x1b1342, 0x07060f])
    };
    let band = smooth(0.0, 0.18, y) * (1.0 - smooth(0.2, 0.55, y));
    let neb = noise3(x * 3.2 + 7.0, y * 3.2, z * 3.2) * 0.65
        + noise3(x * 7.0, y * 7.0, z * 7.0 + 3.0) * 0.35;
    c = c.add(Rgb::hex(0x7a3fb0), band * smooth(0.35, 0.85, neb) * 0.55);
    if y > -0.05 && star > 0.9965 {
        let b = (star - 0.9965) / 0.0035;
        c = c.add(Rgb::new(0.9, 0.92, 1.0), 0.35 + 0.65 * b);
    }
    c
}

fn blue_sky(x: f64, y: f64, z: f64, _star: f64) -> Rgb {
    let mut c = if y >= 0.0 {
        ramp(
            y,
            &[0.0, 0.06, 0.25, 0.6, 1.0],
            &[0xe6f1fb, 0xbfe0ff, 0x7fb4ec, 0x4a88d8, 0x2a63bd],
        )
    } else {
        ramp(-y, &[0.0, 0.08, 0.4], &[0xd6e2ee, 0xa9b8c7, 0x7b8796])
    };
    let a = angle(x, y, z, 0.15, 0.32, 0.94);
    c = c.add(Rgb::new(1.0, 0.97, 0.9), (-a * a / 0.01).exp() * 0.6);
    if a < 0.03 {
        c = Rgb::new(1.0, 1.0, 0.97);
    }
    c
}

fn void_black(_x: f64, _y: f64, _z: f64, _star: f64) -> Rgb {
    Rgb::new(0.0, 0.0, 0.0)
}

struct Preset {
    id: &'static str,
    name: &'static str,
    desc: &'static str,
    func: fn(f64, f64, f64, f64) -> Rgb,
}

const PRESETS: [Preset; 3] = [
    Preset {
        id: "galaxy-night",
        name: "Galaxy Night",
        desc: "Deep violet night with a dense star field.",
        func: galaxy_night,
    },
    Preset {
        id: "blue-sky",
        name: "Realistic Blue Sky",
        desc: "Clear daytime sky with a hazy horizon and a bright sun.",
        func: blue_sky,
    },
    Preset {
        id: "void-black",
        name: "Void Black",
        desc: "Pure black in every direction.",
        func: void_black,
    },
];

struct SimpleRng(u64);

impl SimpleRng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E3779B97F4A7C15)
    }
    fn next_f64(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
}

fn str_seed(s: &str) -> u64 {
    let mut h = 14695981039346656037u64;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn face_dir(face: &str, u: f64, v: f64) -> (f64, f64, f64) {
    let (x, y, z) = match face {
        "ft" => (u, v, 1.0),
        "bk" => (-u, v, -1.0),
        "rt" => (1.0, v, -u),
        "lf" => (-1.0, v, u),
        "up" => (u, 1.0, -v),
        _ => (u, -1.0, v),
    };
    let len = (x * x + y * y + z * z).sqrt();
    (x / len, y / len, z / len)
}

fn render_face(p: &Preset, face: &str) -> Vec<f32> {
    let mut px = vec![0.0f32; FACE_SIZE * FACE_SIZE * 3];
    let mut rng = SimpleRng::new(str_seed(face) ^ str_seed(p.id));
    for j in 0..FACE_SIZE {
        for i in 0..FACE_SIZE {
            let u = (i as f64 + 0.5) / (FACE_SIZE as f64) * 2.0 - 1.0;
            let v = 1.0 - (j as f64 + 0.5) / (FACE_SIZE as f64) * 2.0;
            let (x, y, z) = face_dir(face, u, v);
            let c = (p.func)(x, y, z, rng.next_f64());
            let k = (j * FACE_SIZE + i) * 3;
            px[k] = clamp(c.r) as f32;
            px[k + 1] = clamp(c.g) as f32;
            px[k + 2] = clamp(c.b) as f32;
        }
    }
    px
}

fn to_565(r: f32, g: f32, b: f32) -> u16 {
    let ri = (r.clamp(0.0, 1.0) * 31.0).round() as u16;
    let gi = (g.clamp(0.0, 1.0) * 63.0).round() as u16;
    let bi = (b.clamp(0.0, 1.0) * 31.0).round() as u16;
    (ri << 11) | (gi << 5) | bi
}

fn from_565(c: u16) -> (f32, f32, f32) {
    (
        ((c >> 11) & 31) as f32 / 31.0,
        ((c >> 5) & 63) as f32 / 63.0,
        (c & 31) as f32 / 31.0,
    )
}

fn encode_block(px: &[f32], size: usize, bx: usize, by: usize, w: &mut impl Write) -> std::io::Result<()> {
    let mut block = [0.0f32; 48];
    let mut lo = [1.0f32; 3];
    let mut hi = [0.0f32; 3];
    for j in 0..4 {
        for i in 0..4 {
            for c in 0..3 {
                let v = px[((by * 4 + j) * size + bx * 4 + i) * 3 + c];
                block[(j * 4 + i) * 3 + c] = v;
                if v < lo[c] {
                    lo[c] = v;
                }
                if v > hi[c] {
                    hi[c] = v;
                }
            }
        }
    }
    for c in 0..3 {
        let inset = (hi[c] - lo[c]) / 16.0;
        lo[c] += inset;
        hi[c] -= inset;
    }
    let mut c0 = to_565(hi[0], hi[1], hi[2]);
    let mut c1 = to_565(lo[0], lo[1], lo[2]);
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let mut indices = 0u32;
    if c0 != c1 {
        let (r0, g0, b0) = from_565(c0);
        let (r1, g1, b1) = from_565(c1);
        let a = [r0, g0, b0];
        let b = [r1, g1, b1];
        let mut pal = [[0.0f32; 3]; 4];
        for c in 0..3 {
            pal[0][c] = a[c];
            pal[1][c] = b[c];
            pal[2][c] = (2.0 * a[c] + b[c]) / 3.0;
            pal[3][c] = (a[c] + 2.0 * b[c]) / 3.0;
        }
        for p in 0..16 {
            let mut best = 0u32;
            let mut best_d = f32::MAX;
            for k in 0..4 {
                let dr = block[p * 3] - pal[k][0];
                let dg = block[p * 3 + 1] - pal[k][1];
                let db = block[p * 3 + 2] - pal[k][2];
                let d = dr * dr * 0.3 + dg * dg * 0.59 + db * db * 0.11;
                if d < best_d {
                    best_d = d;
                    best = k as u32;
                }
            }
            indices |= best << (p * 2);
        }
    }
    w.write_all(&c0.to_le_bytes())?;
    w.write_all(&c1.to_le_bytes())?;
    w.write_all(&indices.to_le_bytes())?;
    Ok(())
}

fn downsample(px: &[f32], size: usize) -> Vec<f32> {
    let half = size / 2;
    let mut o = vec![0.0f32; half * half * 3];
    for j in 0..half {
        for i in 0..half {
            for c in 0..3 {
                o[(j * half + i) * 3 + c] = (px[(2 * j * size + 2 * i) * 3 + c]
                    + px[(2 * j * size + 2 * i + 1) * 3 + c]
                    + px[((2 * j + 1) * size + 2 * i) * 3 + c]
                    + px[((2 * j + 1) * size + 2 * i + 1) * 3 + c])
                    * 0.25;
            }
        }
    }
    o
}

fn write_dds(path: &Path, mut px: Vec<f32>, size: usize) -> Result<(), String> {
    let mips = (size as f64).log2() as u32 + 1;
    let file = File::create(path).map_err(|e| e.to_string())?;
    let mut w = BufWriter::new(file);

    let mut write_u32 = |v: u32| w.write_all(&v.to_le_bytes());
    write_u32(0x20534444).map_err(|e| e.to_string())?; // "DDS "
    write_u32(124).map_err(|e| e.to_string())?;
    write_u32(0x1 | 0x2 | 0x4 | 0x1000 | 0x20000 | 0x80000).map_err(|e| e.to_string())?;
    write_u32(size as u32).map_err(|e| e.to_string())?;
    write_u32(size as u32).map_err(|e| e.to_string())?;
    let blocks = (size / 4).max(1) as u32;
    write_u32(blocks * blocks * 8).map_err(|e| e.to_string())?;
    write_u32(0).map_err(|e| e.to_string())?;
    write_u32(mips).map_err(|e| e.to_string())?;
    for _ in 0..11 {
        write_u32(0).map_err(|e| e.to_string())?;
    }
    write_u32(32).map_err(|e| e.to_string())?;
    write_u32(0x4).map_err(|e| e.to_string())?;
    write_u32(0x31545844).map_err(|e| e.to_string())?; // "DXT1"
    for _ in 0..5 {
        write_u32(0).map_err(|e| e.to_string())?;
    }
    write_u32(0x1000 | 0x8 | 0x400000).map_err(|e| e.to_string())?;
    for _ in 0..4 {
        write_u32(0).map_err(|e| e.to_string())?;
    }

    let mut s = size;
    while s >= 1 {
        if s >= 4 {
            for by in 0..(s / 4) {
                for bx in 0..(s / 4) {
                    encode_block(&px, s, bx, by, &mut w).map_err(|e| e.to_string())?;
                }
            }
        } else {
            let mut pad = [0.0f32; 48];
            for j in 0..4 {
                for i in 0..4 {
                    for c in 0..3 {
                        pad[(j * 4 + i) * 3 + c] = px[((j % s) * s + (i % s)) * 3 + c];
                    }
                }
            }
            encode_block(&pad, 4, 0, 0, &mut w).map_err(|e| e.to_string())?;
        }
        if s > 1 {
            px = downsample(&px, s);
        }
        s /= 2;
    }
    w.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn read_dds_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let d = fs::read(path).ok()?;
    if d.len() < 128 {
        return None;
    }
    let magic = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
    let fourcc = u32::from_le_bytes([d[84], d[85], d[86], d[87]]);
    if magic != 0x20534444 || fourcc != 0x31545844 {
        return None;
    }
    let h = u32::from_le_bytes([d[12], d[13], d[14], d[15]]) as usize;
    let wd = u32::from_le_bytes([d[16], d[17], d[18], d[19]]) as usize;
    if wd == 0 || h == 0 || d.len() < 128 + (wd / 4) * (h / 4) * 8 {
        return None;
    }
    let mut rgba = vec![255u8; wd * h * 4];
    let mut o = 128;
    for by in 0..(h / 4) {
        for bx in 0..(wd / 4) {
            let c0 = u16::from_le_bytes([d[o], d[o + 1]]);
            let c1 = u16::from_le_bytes([d[o + 2], d[o + 3]]);
            let idx = u32::from_le_bytes([d[o + 4], d[o + 5], d[o + 6], d[o + 7]]);
            o += 8;
            let (r0, g0, b0) = from_565(c0);
            let (r1, g1, b1) = from_565(c1);
            let to_rgb = |r: f32, g: f32, b: f32| -> [u8; 4] {
                [
                    (r * 255.0) as u8,
                    (g * 255.0) as u8,
                    (b * 255.0) as u8,
                    255,
                ]
            };
            let mut pal = [[0u8; 4]; 4];
            pal[0] = to_rgb(r0, g0, b0);
            pal[1] = to_rgb(r1, g1, b1);
            if c0 > c1 {
                pal[2] = to_rgb((2.0 * r0 + r1) / 3.0, (2.0 * g0 + g1) / 3.0, (2.0 * b0 + b1) / 3.0);
                pal[3] = to_rgb((r0 + 2.0 * r1) / 3.0, (g0 + 2.0 * g1) / 3.0, (b0 + 2.0 * b1) / 3.0);
            } else {
                pal[2] = to_rgb((r0 + r1) * 0.5, (g0 + g1) * 0.5, (b0 + b1) * 0.5);
                pal[3] = [0, 0, 0, 255];
            }
            for p in 0..16 {
                let k = ((idx >> (p * 2)) & 3) as usize;
                let dst = ((by * 4 + p / 4) * wd + (bx * 4 + p % 4)) * 4;
                rgba[dst..dst + 4].copy_from_slice(&pal[k]);
            }
        }
    }
    Some((wd as u32, h as u32, rgba))
}

fn render_preview(p: &Preset) -> Vec<u8> {
    const W: usize = 320;
    const H: usize = 180;
    let mut rgba = vec![255u8; W * H * 4];
    let mut rng = SimpleRng::new(str_seed(p.id));
    let pitch = 0.12f64;
    let f = 0.85f64.tan();
    for j in 0..H {
        for i in 0..W {
            let vx = ((i as f64 + 0.5) / W as f64 * 2.0 - 1.0) * f;
            let vy = (1.0 - (j as f64 + 0.5) / H as f64 * 2.0) * f * (H as f64 / W as f64);
            let y = vy * pitch.cos() + pitch.sin();
            let z = -vy * pitch.sin() + pitch.cos();
            let len = (vx * vx + y * y + z * z).sqrt();
            let s1 = rng.next_f64();
            let star = if s1 > 0.5 { rng.next_f64() } else { 0.0 };
            let c = (p.func)(vx / len, y / len, z / len, star);
            let dst = (j * W + i) * 4;
            rgba[dst] = (clamp(c.r) * 255.0) as u8;
            rgba[dst + 1] = (clamp(c.g) * 255.0) as u8;
            rgba[dst + 2] = (clamp(c.b) * 255.0) as u8;
            rgba[dst + 3] = 255;
        }
    }
    encode_png_rgba(W as u32, H as u32, &rgba)
}

fn crop_preview(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let band = (w * 9 / 16).max(1).min(h);
    let y0 = ((h as i32 - band as i32) / 2 - (h as i32 / 10)).clamp(0, (h - band) as i32) as u32;
    let mut cropped = vec![0u8; (w * band * 4) as usize];
    for y in 0..band {
        let src_start = (((y0 + y) * w) * 4) as usize;
        let dst_start = ((y * w) * 4) as usize;
        let row_len = (w * 4) as usize;
        cropped[dst_start..dst_start + row_len]
            .copy_from_slice(&rgba[src_start..src_start + row_len]);
    }
    let scaled = resize_rgba(&cropped, w, band, 320, 180, false);
    encode_png_rgba(320, 180, &scaled)
}

pub struct Skies;

impl Skies {
    pub fn resolve(id: Option<&str>) -> String {
        let id = match id {
            Some(s) if !s.is_empty() && s != DEFAULT_SKY => s,
            _ => return DEFAULT_SKY.to_string(),
        };
        if PRESETS.iter().any(|p| p.id == id) {
            return id.to_string();
        }
        if id.starts_with("custom-") && SKIES_DIR.join(id).is_dir() {
            return id.to_string();
        }
        log::write(format!(
            "Sky {} no longer exists; using Roblox's default sky",
            id
        ));
        DEFAULT_SKY.to_string()
    }

    pub fn remove_retired() {
        for id in RETIRED {
            let dir = SKIES_DIR.join(id);
            if dir.is_dir() {
                match fs::remove_dir_all(&dir) {
                    Ok(()) => log::write(format!("Removed the retired sky preset {}", id)),
                    Err(e) => log::write(format!(
                        "Couldn't remove the retired sky preset {}: {}",
                        id, e
                    )),
                }
            }
        }
    }

    fn sky_dir(version_dir: &Path) -> PathBuf {
        version_dir
            .join("PlatformContent")
            .join("pc")
            .join("textures")
            .join("sky")
    }

    fn preview_of(id: &str, version_dir: Option<&Path>) -> Option<String> {
        let cache = SKIES_DIR.join(id).join("preview.png");
        if let Ok(bytes) = fs::read(&cache) {
            return Some(format!("data:image/png;base64,{}", BASE64.encode(bytes)));
        }
        let png_bytes = if let Some(p) = PRESETS.iter().find(|x| x.id == id) {
            Some(render_preview(p))
        } else if id == DEFAULT_SKY {
            let vdir = version_dir?;
            let sky_dir = Self::sky_dir(vdir);
            let mut ft = sky_dir.join("keystrap-original").join("sky512_ft.tex");
            if !ft.exists() {
                ft = sky_dir.join("sky512_ft.tex");
            }
            let (w, h, rgba) = read_dds_rgba(&ft)?;
            Some(crop_preview(w, h, &rgba))
        } else {
            None
        }?;

        if let Some(parent) = cache.parent() {
            let _ = fs::create_dir_all(parent);
            let _ = fs::write(&cache, &png_bytes);
        }
        Some(format!("data:image/png;base64,{}", BASE64.encode(png_bytes)))
    }

    pub fn list(version_dir: Option<&Path>) -> Vec<Value> {
        let mut items = Vec::new();
        let make_item = |id: &str, name: &str, desc: &str, custom: bool| -> Value {
            json!({
                "id": id,
                "name": name,
                "desc": desc,
                "custom": custom,
                "preview": Self::preview_of(id, version_dir),
            })
        };

        items.push(make_item(
            DEFAULT_SKY,
            "Roblox Default",
            "The sky Roblox ships with.",
            false,
        ));
        for p in &PRESETS {
            items.push(make_item(p.id, p.name, p.desc, false));
        }

        if let Ok(entries) = fs::read_dir(&*SKIES_DIR) {
            let mut custom_dirs: Vec<(SystemTime, PathBuf)> = entries
                .flatten()
                .filter_map(|e| {
                    let path = e.path();
                    let fname = path.file_name()?.to_str()?;
                    if path.is_dir() && fname.starts_with("custom-") {
                        let ctime = e
                            .metadata()
                            .and_then(|m| m.created())
                            .unwrap_or(SystemTime::UNIX_EPOCH);
                        Some((ctime, path))
                    } else {
                        None
                    }
                })
                .collect();
            custom_dirs.sort_by_key(|(t, _)| *t);
            for (_, d) in custom_dirs {
                let id = d.file_name().unwrap().to_string_lossy().to_string();
                let name_file = d.join("name.txt");
                let name = fs::read_to_string(name_file)
                    .map(|s| s.trim().to_string())
                    .ok()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Custom sky".to_string());
                items.push(make_item(&id, &name, "Imported from your files.", true));
            }
        }
        items
    }

    fn ensure(id: &str, mut progress: impl FnMut(&str)) -> Result<PathBuf, String> {
        let dir = SKIES_DIR.join(id);
        if FACES
            .iter()
            .all(|f| dir.join(format!("sky512_{}.tex", f)).exists())
        {
            return Ok(dir);
        }
        let p = PRESETS
            .iter()
            .find(|x| x.id == id)
            .ok_or_else(|| "This sky's files are missing. Import it again.".to_string())?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for face in FACES {
            progress(&format!("Rendering {} ({})…", p.name, face));
            let tmp = dir.join(format!("sky512_{}.tmp", face));
            let tex = dir.join(format!("sky512_{}.tex", face));
            write_dds(&tmp, render_face(p, face), FACE_SIZE)?;
            fs::copy(&tmp, &tex).map_err(|e| e.to_string())?;
            let _ = fs::remove_file(&tmp);
        }
        log::write(format!("Rendered sky preset {}", p.name));
        Ok(dir)
    }

    pub fn prepare(id: &str, progress: impl FnMut(&str)) -> Result<(), String> {
        if id != DEFAULT_SKY {
            Self::ensure(id, progress)?;
        }
        Ok(())
    }

    pub fn apply_to(
        version_dir: &Path,
        id: &str,
        progress: impl FnMut(&str),
    ) -> Result<(), String> {
        let sky_dir = Self::sky_dir(version_dir);
        if !sky_dir.join("sky512_ft.tex").exists() {
            return Err("This Roblox version has no sky files to replace.".to_string());
        }
        let backup = sky_dir.join("keystrap-original");
        if !backup.exists() {
            if id == DEFAULT_SKY {
                return Ok(());
            }
            fs::create_dir_all(&backup).map_err(|e| e.to_string())?;
            for f in FACES {
                let fname = format!("sky512_{}.tex", f);
                fs::copy(sky_dir.join(&fname), backup.join(&fname)).map_err(|e| e.to_string())?;
            }
        }
        let src = if id == DEFAULT_SKY {
            backup.clone()
        } else {
            Self::ensure(id, progress)?
        };
        for f in FACES {
            let fname = format!("sky512_{}.tex", f);
            fs::copy(src.join(&fname), sky_dir.join(&fname)).map_err(|_| {
                "Roblox is using its sky files. Close Roblox, then try again.".to_string()
            })?;
        }
        if id == DEFAULT_SKY {
            let _ = fs::remove_dir_all(&backup);
        }
        log::write(format!("Applied sky {} to {}", id, version_dir.display()));
        Ok(())
    }

    pub fn import(files: &[PathBuf]) -> Result<String, String> {
        if files.iter().any(|f| {
            let s = f.to_string_lossy().to_ascii_lowercase();
            s.ends_with(".rbxm") || s.ends_with(".rbxmx")
        }) {
            return Err("Roblox model files only point to images stored on Roblox's servers, which Keystrap can't download. Export the sky's six images and import those instead.".to_string());
        }

        let mut by_face: HashMap<String, PathBuf> = HashMap::new();
        for f in files {
            let stem = match f.file_stem().and_then(|s| s.to_str()) {
                Some(s) => s,
                None => continue,
            };
            if let Some(face) = match_face_suffix(stem) {
                by_face.insert(face.to_string(), f.clone());
            }
        }

        let missing: Vec<&str> = FACES
            .iter()
            .copied()
            .filter(|&f| !by_face.contains_key(f))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "Choose all six sky images, named so their side is at the end, like sky_bk, sky_dn, sky_ft, sky_lf, sky_rt and sky_up (back, down, front, left, right and up also work). Missing: {}.",
                missing.join(", ")
            ));
        }

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let id = format!("custom-{:x}", nanos);
        let dir = SKIES_DIR.join(&id);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

        let result = (|| -> Result<(), String> {
            for face in FACES {
                let src = &by_face[face];
                let dest = dir.join(format!("sky512_{}.tex", face));
                let ext = src
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext == "tex" || ext == "dds" {
                    let bytes = fs::read(src).map_err(|e| e.to_string())?;
                    if bytes.len() < 4 || &bytes[0..4] != b"DDS " {
                        let fname = src.file_name().unwrap_or_default().to_string_lossy();
                        return Err(format!("{} isn't a DDS texture.", fname));
                    }
                    fs::copy(src, &dest).map_err(|e| e.to_string())?;
                } else {
                    let bytes = fs::read(src).map_err(|e| e.to_string())?;
                    let (w, h, rgba) = decode_any_image_rgba(&bytes)?;
                    let scaled = resize_rgba(&rgba, w, h, FACE_SIZE as u32, FACE_SIZE as u32, false);
                    let mut px = vec![0.0f32; FACE_SIZE * FACE_SIZE * 3];
                    for i in 0..(FACE_SIZE * FACE_SIZE) {
                        px[i * 3] = scaled[i * 4] as f32 / 255.0;
                        px[i * 3 + 1] = scaled[i * 4 + 1] as f32 / 255.0;
                        px[i * 3 + 2] = scaled[i * 4 + 2] as f32 / 255.0;
                    }
                    write_dds(&dest, px, FACE_SIZE)?;
                }
            }

            let ft_src = &by_face["ft"];
            let ft_ext = ft_src
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let ft_decoded = if ft_ext == "tex" || ft_ext == "dds" {
                read_dds_rgba(&dir.join("sky512_ft.tex"))
            } else {
                fs::read(ft_src)
                    .ok()
                    .and_then(|b| decode_any_image_rgba(&b).ok())
            };
            if let Some((w, h, rgba)) = ft_decoded {
                let prev = crop_preview(w, h, &rgba);
                let _ = fs::write(dir.join("preview.png"), prev);
            }

            let ft_stem = ft_src
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Custom sky");
            let name = strip_face_suffix(ft_stem);
            let _ = fs::write(
                dir.join("name.txt"),
                if name.is_empty() { "Custom sky" } else { &name },
            );
            log::write(format!("Imported custom sky {}", id));
            Ok(())
        })();

        if let Err(e) = result {
            let _ = fs::remove_dir_all(&dir);
            return Err(e);
        }
        Ok(id)
    }

    pub fn delete(id: &str) -> Result<(), String> {
        if !id.starts_with("custom-") {
            return Err("Only imported skies can be deleted.".to_string());
        }
        let dir = SKIES_DIR.join(id);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        log::write(format!("Deleted custom sky {}", id));
        Ok(())
    }
}

fn match_face_suffix(stem: &str) -> Option<&'static str> {
    let lower = stem.to_ascii_lowercase();
    let suffixes: [(&str, &str); 13] = [
        ("bottom", "dn"),
        ("front", "ft"),
        ("right", "rt"),
        ("back", "bk"),
        ("down", "dn"),
        ("left", "lf"),
        ("top", "up"),
        ("bk", "bk"),
        ("dn", "dn"),
        ("ft", "ft"),
        ("lf", "lf"),
        ("rt", "rt"),
        ("up", "up"),
    ];
    for (suf, canonical) in suffixes {
        if lower == suf {
            return Some(canonical);
        }
        if lower.ends_with(suf) {
            let prefix_len = lower.len() - suf.len();
            if let Some(prev) = lower[..prefix_len].chars().last() {
                if matches!(prev, '_' | '-' | ' ' | '.') {
                    return Some(canonical);
                }
            }
        }
    }
    None
}

fn strip_face_suffix(stem: &str) -> String {
    let lower = stem.to_ascii_lowercase();
    let suffixes = [
        "bottom", "front", "right", "back", "down", "left", "top", "bk", "dn", "ft", "lf", "rt",
        "up",
    ];
    for suf in suffixes {
        if lower.ends_with(suf) {
            let prefix = &stem[..stem.len() - suf.len()];
            return prefix
                .trim_end_matches(['_', '-', ' ', '.'])
                .trim()
                .to_string();
        }
    }
    stem.trim().to_string()
}
