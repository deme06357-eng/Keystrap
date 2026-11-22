use crc32fast::Hasher as Crc32Hasher;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

// ==================== RFC 1321 MD5 ====================

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
    5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

pub struct Md5 {
    state: [u32; 4],
    count: u64,
    buffer: [u8; 64],
    buf_len: usize,
}

impl Md5 {
    pub fn new() -> Self {
        Self {
            state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476],
            count: 0,
            buffer: [0u8; 64],
            buf_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.count += data.len() as u64;
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buffer[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buffer;
                self.process_block(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.process_block(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn process_block(&mut self, block: &[u8; 64]) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (self.state[0], self.state[1], self.state[2], self.state[3]);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(MD5_K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(MD5_S[i]));
            a = temp;
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
    }

    pub fn finalize(mut self) -> [u8; 16] {
        let bit_len = self.count.wrapping_mul(8);
        self.buffer[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for i in self.buf_len..64 {
                self.buffer[i] = 0;
            }
            let block = self.buffer;
            self.process_block(&block);
            self.buf_len = 0;
        }
        for i in self.buf_len..56 {
            self.buffer[i] = 0;
        }
        self.buffer[56..64].copy_from_slice(&bit_len.to_le_bytes());
        let block = self.buffer;
        self.process_block(&block);

        let mut out = [0u8; 16];
        for i in 0..4 {
            out[i * 4..i * 4 + 4].copy_from_slice(&self.state[i].to_le_bytes());
        }
        out
    }
}

pub fn md5_hex_of_file(path: &Path) -> io::Result<String> {
    let mut f = File::open(path)?;
    let mut md5 = Md5::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        md5.update(&buf[..n]);
    }
    let digest = md5.finalize();
    Ok(digest.iter().map(|b| format!("{:02x}", b)).collect())
}

// ==================== ZIP ARCHIVE EXTRACTOR ====================

pub fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let mut file = File::open(zip_path).map_err(|e| format!("Failed to open zip: {}", e))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("Metadata error: {}", e))?
        .len();
    if file_len < 22 {
        return Err("Invalid zip file (too small)".to_string());
    }

    // Search backwards for End of Central Directory signature 0x06054b50
    let search_len = file_len.min(65557) as usize;
    file.seek(SeekFrom::End(-(search_len as i64)))
        .map_err(|e| e.to_string())?;
    let mut tail = vec![0u8; search_len];
    file.read_exact(&mut tail).map_err(|e| e.to_string())?;

    let mut eocd_pos = None;
    for i in (0..=tail.len() - 22).rev() {
        if tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] {
            eocd_pos = Some(i);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| "ZIP End of Central Directory not found".to_string())?;
    let cd_entries = u16::from_le_bytes([tail[eocd + 10], tail[eocd + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        tail[eocd + 12],
        tail[eocd + 13],
        tail[eocd + 14],
        tail[eocd + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        tail[eocd + 16],
        tail[eocd + 17],
        tail[eocd + 18],
        tail[eocd + 19],
    ]) as u64;

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| e.to_string())?;
    let mut cd_buf = vec![0u8; cd_size];
    file.read_exact(&mut cd_buf).map_err(|e| e.to_string())?;

    struct ZipEntry {
        name: String,
        method: u16,
        crc32: u32,
        comp_size: u64,
        local_offset: u64,
    }

    let mut entries = Vec::with_capacity(cd_entries);
    let mut pos = 0;
    while pos + 46 <= cd_buf.len() {
        if cd_buf[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let method = u16::from_le_bytes([cd_buf[pos + 10], cd_buf[pos + 11]]);
        let crc32 = u32::from_le_bytes([
            cd_buf[pos + 16],
            cd_buf[pos + 17],
            cd_buf[pos + 18],
            cd_buf[pos + 19],
        ]);
        let comp_size = u32::from_le_bytes([
            cd_buf[pos + 20],
            cd_buf[pos + 21],
            cd_buf[pos + 22],
            cd_buf[pos + 23],
        ]) as u64;
        let name_len = u16::from_le_bytes([cd_buf[pos + 28], cd_buf[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd_buf[pos + 30], cd_buf[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd_buf[pos + 32], cd_buf[pos + 33]]) as usize;
        let local_offset = u32::from_le_bytes([
            cd_buf[pos + 42],
            cd_buf[pos + 43],
            cd_buf[pos + 44],
            cd_buf[pos + 45],
        ]) as u64;

        if pos + 46 + name_len > cd_buf.len() {
            break;
        }
        let name = String::from_utf8_lossy(&cd_buf[pos + 46..pos + 46 + name_len]).to_string();
        entries.push(ZipEntry {
            name,
            method,
            crc32,
            comp_size,
            local_offset,
        });
        pos += 46 + name_len + extra_len + comment_len;
    }

    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;

    for entry in entries {
        if entry.name.ends_with('/') || entry.name.ends_with('\\') {
            continue;
        }
        // Sanitize relative path to prevent zip-slip path traversal
        let normalized = entry.name.replace('/', "\\");
        let rel_path = Path::new(normalized.trim_start_matches('\\'));
        let mut clean_rel = PathBuf::new();
        let mut unsafe_path = false;
        for comp in rel_path.components() {
            match comp {
                Component::Normal(p) => clean_rel.push(p),
                Component::CurDir => {}
                _ => {
                    unsafe_path = true;
                    break;
                }
            }
        }
        if unsafe_path || clean_rel.as_os_str().is_empty() {
            continue;
        }
        let out_path = dest_dir.join(&clean_rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }

        // Read local file header at local_offset
        file.seek(SeekFrom::Start(entry.local_offset))
            .map_err(|e| e.to_string())?;
        let mut lfh = [0u8; 30];
        file.read_exact(&mut lfh).map_err(|e| e.to_string())?;
        if lfh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err(format!("Bad local file header for {}", entry.name));
        }
        let lfh_name_len = u16::from_le_bytes([lfh[26], lfh[27]]) as u64;
        let lfh_extra_len = u16::from_le_bytes([lfh[28], lfh[29]]) as u64;
        let data_offset = entry.local_offset + 30 + lfh_name_len + lfh_extra_len;
        file.seek(SeekFrom::Start(data_offset))
            .map_err(|e| e.to_string())?;

        let mut limited = (&mut file).take(entry.comp_size);
        let mut out_file = File::create(&out_path).map_err(|e| e.to_string())?;
        let mut hasher = Crc32Hasher::new();
        let mut buf = [0u8; 65536];

        match entry.method {
            0 => {
                loop {
                    let n = limited.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                    out_file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                }
            }
            8 => {
                let mut decoder = DeflateDecoder::new(limited);
                loop {
                    let n = decoder.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                    out_file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                }
            }
            m => return Err(format!("Unsupported compression method {} in {}", m, entry.name)),
        }

        let actual_crc = hasher.finalize();
        if actual_crc != entry.crc32 {
            return Err(format!("CRC mismatch extracting {}", entry.name));
        }
    }

    Ok(())
}

// ==================== PNG & IMAGE ENCODER / DECODER / RESIZER ====================

pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (width * height * 4) as usize);
    let mut out = Vec::with_capacity(rgba.len() / 2 + 128);
    // PNG signature
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    fn write_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc = Crc32Hasher::new();
        crc.update(tag);
        crc.update(data);
        out.extend_from_slice(&crc.finalize().to_be_bytes());
    }

    // IHDR: width(4), height(4), bit_depth=8, color_type=6 (RGBA), compression=0, filter=0, interlace=0
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_chunk(&mut out, b"IHDR", &ihdr);

    // Filter 0 (None) scanlines compressed with Zlib
    let row_bytes = (width * 4) as usize;
    let mut raw_scanlines = Vec::with_capacity((row_bytes + 1) * height as usize);
    for y in 0..height as usize {
        raw_scanlines.push(0u8); // Filter type 0
        raw_scanlines.extend_from_slice(&rgba[y * row_bytes..(y + 1) * row_bytes]);
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    let _ = encoder.write_all(&raw_scanlines);
    let idat = encoder.finish().unwrap_or_default();
    write_chunk(&mut out, b"IDAT", &idat);

    // IEND
    write_chunk(&mut out, b"IEND", &[]);
    out
}

pub fn decode_png_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.len() < 33 || &bytes[0..8] != &[137, 80, 78, 71, 13, 10, 26, 10] {
        return Err("Not a valid PNG".to_string());
    }
    let mut pos = 8;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut bit_depth = 0u8;
    let mut color_type = 0u8;
    let mut interlace = 0u8;
    let mut plte: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat = Vec::new();

    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
        let tag = &bytes[pos + 4..pos + 8];
        if pos + 12 + len > bytes.len() {
            break;
        }
        let data = &bytes[pos + 8..pos + 8 + len];
        match tag {
            b"IHDR" if len >= 13 => {
                width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                bit_depth = data[8];
                color_type = data[9];
                interlace = data[12];
            }
            b"PLTE" => {
                for chunk in data.chunks_exact(3) {
                    plte.push([chunk[0], chunk[1], chunk[2]]);
                }
            }
            b"tRNS" => {
                trns = data.to_vec();
            }
            b"IDAT" => {
                idat.extend_from_slice(data);
            }
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }

    if width == 0 || height == 0 || bit_depth != 8 || interlace != 0 {
        return Err("Unsupported PNG format".to_string());
    }

    let bpp: usize = match color_type {
        0 => 1, // Grayscale
        2 => 3, // RGB
        3 => 1, // Indexed
        4 => 2, // Grayscale + Alpha
        6 => 4, // RGBA
        _ => return Err("Unsupported PNG color type".to_string()),
    };

    let mut decoder = ZlibDecoder::new(&idat[..]);
    let mut decompressed = Vec::new();
    decoder
        .read_to_end(&mut decompressed)
        .map_err(|e| format!("PNG inflate error: {}", e))?;

    let stride = width as usize * bpp;
    let expected = (stride + 1) * height as usize;
    if decompressed.len() < expected {
        return Err("Truncated PNG image data".to_string());
    }

    fn paeth(a: u8, b: u8, c: u8) -> u8 {
        let a = a as i32;
        let b = b as i32;
        let c = c as i32;
        let p = a + b - c;
        let pa = (p - a).abs();
        let pb = (p - b).abs();
        let pc = (p - c).abs();
        if pa <= pb && pa <= pc {
            a as u8
        } else if pb <= pc {
            b as u8
        } else {
            c as u8
        }
    }

    let mut recon = vec![0u8; stride * height as usize];
    for y in 0..height as usize {
        let filter = decompressed[y * (stride + 1)];
        let src = &decompressed[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        let row_start = y * stride;
        for x in 0..stride {
            let a = if x >= bpp { recon[row_start + x - bpp] } else { 0 };
            let b = if y > 0 { recon[row_start - stride + x] } else { 0 };
            let c = if y > 0 && x >= bpp {
                recon[row_start - stride + x - bpp]
            } else {
                0
            };
            let v = match filter {
                0 => src[x],
                1 => src[x].wrapping_add(a),
                2 => src[x].wrapping_add(b),
                3 => src[x].wrapping_add(((a as u16 + b as u16) / 2) as u8),
                4 => src[x].wrapping_add(paeth(a, b, c)),
                _ => src[x],
            };
            recon[row_start + x] = v;
        }
    }

    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    match color_type {
        6 => rgba.extend_from_slice(&recon),
        2 => {
            for px in recon.chunks_exact(3) {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        4 => {
            for px in recon.chunks_exact(2) {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        0 => {
            for &g in &recon {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        3 => {
            for &idx in &recon {
                let i = idx as usize;
                let rgb = plte.get(i).copied().unwrap_or([0, 0, 0]);
                let alpha = trns.get(i).copied().unwrap_or(255);
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], alpha]);
            }
        }
        _ => unreachable!(),
    }

    Ok((width, height, rgba))
}

pub fn decode_bmp_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return Err("Not a valid BMP".to_string());
    }
    let data_offset = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    let width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let height = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
    let compression = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);

    if width <= 0 || height == 0 || (bpp != 24 && bpp != 32) || (compression != 0 && compression != 3) {
        return Err("Unsupported BMP format".to_string());
    }
    let top_down = height < 0;
    let w = width as u32;
    let h = height.unsigned_abs();
    let bytes_per_px = (bpp / 8) as usize;
    let row_stride = (w as usize * bytes_per_px + 3) & !3;

    if data_offset + row_stride * (h as usize) > bytes.len() {
        return Err("Truncated BMP data".to_string());
    }

    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        let src_y = if top_down { y } else { (h as usize) - 1 - y };
        let src_row = &bytes[data_offset + src_y * row_stride..];
        for x in 0..w as usize {
            let b = src_row[x * bytes_per_px];
            let g = src_row[x * bytes_per_px + 1];
            let r = src_row[x * bytes_per_px + 2];
            let a = if bytes_per_px == 4 {
                src_row[x * bytes_per_px + 3]
            } else {
                255
            };
            let dst = (y * w as usize + x) * 4;
            rgba[dst..dst + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    Ok((w, h, rgba))
}

pub fn decode_ico_or_cur_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.len() < 22 || bytes[0] != 0 || bytes[1] != 0 || (bytes[2] != 1 && bytes[2] != 2) || bytes[3] != 0 {
        return Err("That isn't a cursor or icon file Keystrap can read.".to_string());
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if count == 0 || bytes.len() < 6 + count * 16 {
        return Err("That isn't a cursor or icon file Keystrap can read.".to_string());
    }

    // Pick entry closest to 64x64 (or largest up to 256)
    let mut best_offset = 0usize;
    let mut best_size = 0usize;
    let mut best_score = -1i32;

    for i in 0..count {
        let e = &bytes[6 + i * 16..6 + (i + 1) * 16];
        let w = if e[0] == 0 { 256 } else { e[0] as i32 };
        let bpp = u16::from_le_bytes([e[6], e[7]]) as i32;
        let size = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let offset = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        if offset + size > bytes.len() || size == 0 {
            continue;
        }
        let dist = (w - 64).abs();
        let score = 1000 - dist * 4 + bpp;
        if score > best_score {
            best_score = score;
            best_offset = offset;
            best_size = size;
        }
    }

    if best_size == 0 {
        return Err("That isn't a cursor or icon file Keystrap can read.".to_string());
    }

    let img_data = &bytes[best_offset..best_offset + best_size];
    if img_data.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
        return decode_png_rgba(img_data);
    }

    // Otherwise DIB BITMAPINFOHEADER
    if img_data.len() < 40 {
        return Err("That isn't a cursor or icon file Keystrap can read.".to_string());
    }
    let header_size = u32::from_le_bytes([img_data[0], img_data[1], img_data[2], img_data[3]]) as usize;
    let width = i32::from_le_bytes([img_data[4], img_data[5], img_data[6], img_data[7]]);
    let height_2x = i32::from_le_bytes([img_data[8], img_data[9], img_data[10], img_data[11]]);
    let bpp = u16::from_le_bytes([img_data[14], img_data[15]]);
    if width <= 0 || height_2x <= 0 {
        return Err("That isn't a cursor or icon file Keystrap can read.".to_string());
    }
    let w = width as u32;
    let h = (height_2x / 2) as u32;

    if bpp == 32 {
        let row_stride = (w * 4) as usize;
        if header_size + row_stride * (h as usize) > img_data.len() {
            return Err("That isn't a cursor or icon file Keystrap can read.".to_string());
        }
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        let mut any_alpha = false;
        for y in 0..h as usize {
            let src_y = (h as usize) - 1 - y;
            let src = &img_data[header_size + src_y * row_stride..];
            for x in 0..w as usize {
                let b = src[x * 4];
                let g = src[x * 4 + 1];
                let r = src[x * 4 + 2];
                let a = src[x * 4 + 3];
                if a != 0 {
                    any_alpha = true;
                }
                let dst = (y * w as usize + x) * 4;
                rgba[dst..dst + 4].copy_from_slice(&[r, g, b, a]);
            }
        }
        if !any_alpha {
            // Apply 1-bit AND mask if alpha channel is all zero
            let mask_offset = header_size + row_stride * (h as usize);
            let mask_stride = (((w as usize + 7) / 8) + 3) & !3;
            for y in 0..h as usize {
                let src_y = (h as usize) - 1 - y;
                let mask_row_pos = mask_offset + src_y * mask_stride;
                for x in 0..w as usize {
                    let bit = if mask_row_pos + (x / 8) < img_data.len() {
                        (img_data[mask_row_pos + (x / 8)] >> (7 - (x % 8))) & 1
                    } else {
                        0
                    };
                    let dst = (y * w as usize + x) * 4;
                    rgba[dst + 3] = if bit == 0 { 255 } else { 0 };
                }
            }
        }
        return Ok((w, h, rgba));
    } else if bpp == 24 {
        let row_stride = ((w as usize * 3) + 3) & !3;
        let mask_offset = header_size + row_stride * (h as usize);
        let mask_stride = (((w as usize + 7) / 8) + 3) & !3;
        if mask_offset > img_data.len() {
            return Err("That isn't a cursor or icon file Keystrap can read.".to_string());
        }
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            let src_y = (h as usize) - 1 - y;
            let src = &img_data[header_size + src_y * row_stride..];
            let mask_row_pos = mask_offset + src_y * mask_stride;
            for x in 0..w as usize {
                let b = src[x * 3];
                let g = src[x * 3 + 1];
                let r = src[x * 3 + 2];
                let bit = if mask_row_pos + (x / 8) < img_data.len() {
                    (img_data[mask_row_pos + (x / 8)] >> (7 - (x % 8))) & 1
                } else {
                    0
                };
                let dst = (y * w as usize + x) * 4;
                rgba[dst..dst + 4].copy_from_slice(&[r, g, b, if bit == 0 { 255 } else { 0 }]);
            }
        }
        return Ok((w, h, rgba));
    }

    Err("That isn't a cursor or icon file Keystrap can read.".to_string())
}

pub fn decode_any_image_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
        decode_png_rgba(bytes)
    } else if bytes.starts_with(b"BM") {
        decode_bmp_rgba(bytes)
    } else if bytes.len() >= 6 && bytes[0] == 0 && bytes[1] == 0 && (bytes[2] == 1 || bytes[2] == 2) && bytes[3] == 0 {
        decode_ico_or_cur_rgba(bytes)
    } else {
        Err("One of those files isn't an image Keystrap can read. Use PNG, BMP or DDS.".to_string())
    }
}

pub fn resize_rgba(
    src: &[u8],
    sw: u32,
    sh: u32,
    dw: u32,
    dh: u32,
    nearest: bool,
) -> Vec<u8> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut dst = vec![0u8; (dw * dh * 4) as usize];
    for dy in 0..dh {
        let fy = (dy as f32 + 0.5) * (sh as f32 / dh as f32) - 0.5;
        for dx in 0..dw {
            let fx = (dx as f32 + 0.5) * (sw as f32 / dw as f32) - 0.5;
            let out_idx = ((dy * dw + dx) * 4) as usize;
            if nearest {
                let sx = fx.round().clamp(0.0, (sw - 1) as f32) as u32;
                let sy = fy.round().clamp(0.0, (sh - 1) as f32) as u32;
                let in_idx = ((sy * sw + sx) * 4) as usize;
                dst[out_idx..out_idx + 4].copy_from_slice(&src[in_idx..in_idx + 4]);
            } else {
                let x0 = fx.floor().clamp(0.0, (sw - 1) as f32) as u32;
                let y0 = fy.floor().clamp(0.0, (sh - 1) as f32) as u32;
                let x1 = (x0 + 1).min(sw - 1);
                let y1 = (y0 + 1).min(sh - 1);
                let tx = (fx - fx.floor()).clamp(0.0, 1.0);
                let ty = (fy - fy.floor()).clamp(0.0, 1.0);

                let i00 = ((y0 * sw + x0) * 4) as usize;
                let i10 = ((y0 * sw + x1) * 4) as usize;
                let i01 = ((y1 * sw + x0) * 4) as usize;
                let i11 = ((y1 * sw + x1) * 4) as usize;

                for c in 0..4 {
                    let v00 = src[i00 + c] as f32;
                    let v10 = src[i10 + c] as f32;
                    let v01 = src[i01 + c] as f32;
                    let v11 = src[i11 + c] as f32;
                    let top = v00 + (v10 - v00) * tx;
                    let bot = v01 + (v11 - v01) * tx;
                    let val = top + (bot - top) * ty;
                    dst[out_idx + c] = val.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    dst
}

pub fn resize_rgba_centered(
    src: &[u8],
    sw: u32,
    sh: u32,
    canvas_w: u32,
    canvas_h: u32,
    cap_scale_at_one: bool,
) -> Vec<u8> {
    let mut k = (canvas_w as f64 / sw as f64).min(canvas_h as f64 / sh as f64);
    if cap_scale_at_one {
        k = k.min(1.0);
    }
    let target_w = ((sw as f64 * k).round() as u32).max(1).min(canvas_w);
    let target_h = ((sh as f64 * k).round() as u32).max(1).min(canvas_h);
    let scaled = resize_rgba(src, sw, sh, target_w, target_h, k >= 1.0 && cap_scale_at_one);

    let mut canvas = vec![0u8; (canvas_w * canvas_h * 4) as usize];
    let off_x = (canvas_w - target_w) / 2;
    let off_y = (canvas_h - target_h) / 2;

    for y in 0..target_h {
        for x in 0..target_w {
            let s_idx = ((y * target_w + x) * 4) as usize;
            let d_idx = (((off_y + y) * canvas_w + (off_x + x)) * 4) as usize;
            canvas[d_idx..d_idx + 4].copy_from_slice(&scaled[s_idx..s_idx + 4]);
        }
    }
    canvas
}
