//! Comparator `png-pixels-1` of the computational cache (FCC): two PNG
//! files are the same result when their decoded pixels are exactly equal,
//! whatever their compression, filters, interlacing, palette, text and
//! dates. Only the Master runs it, on the files it stores; it never
//! changes them. Anything it cannot read whole and check gives `None`, and
//! the caller then compares the file's bytes, as without a comparator.
//! Design: docs/superpowers/specs/2026-12-23-comparador-png-design.md.
//!
//! The digest covers the width, the height, every pixel as RGBA with 16
//! bits per channel (palette and transparency applied, smaller depths
//! scaled exactly) and the other ancillary chunks as they are (gamma,
//! colour profile, physical size...): all but text (`tEXt`, `zTXt`,
//! `iTXt`) and the time (`tIME`).

use std::io::Read;
use std::sync::OnceLock;

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};
use sha2::{Digest, Sha256};

pub const NAME: &str = "png-pixels-1";

const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
/// Decompressed image data (filter bytes included) it reads at most: a
/// bound on time (about 2 s on the ASUS) and on a compression bomb.
const MAX_DATA_BYTES: u64 = 1 << 30;
/// One row of one pass, filter byte included.
const MAX_ROW_BYTES: u64 = 64 << 20;
/// An interlaced image is put together whole before it is hashed.
const MAX_IMAGE_BYTES: u64 = 256 << 20;
const PIECE: usize = 64 << 10;

/// The digest of a PNG's decoded pixels, or `None` if `reader` is not a
/// PNG that this decoder reads whole and finds correct.
pub fn digest(mut reader: impl Read) -> Option<String> {
    let mut signature = [0u8; 8];
    reader.read_exact(&mut signature).ok()?;
    if signature != SIGNATURE {
        return None;
    }
    let mut header: Option<Header> = None;
    let mut palette: Option<Vec<[u8; 3]>> = None;
    let mut trns: Option<Vec<u8>> = None;
    let mut extra = Sha256::new();
    let mut pixels: Option<Pixels> = None;
    // 0: before the image data, 1: in it, 2: after it.
    let mut stage = 0;
    loop {
        let length = read_u32(&mut reader)?;
        if length > 0x7fff_ffff {
            return None;
        }
        let mut kind = [0u8; 4];
        reader.read_exact(&mut kind).ok()?;
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            return None;
        }
        if header.is_none() && &kind != b"IHDR" {
            return None;
        }
        if stage == 1 && &kind != b"IDAT" {
            stage = 2;
        }
        let mut crc = Crc::new();
        crc.update(&kind);
        match &kind {
            b"IHDR" => {
                if header.is_some() || length != 13 {
                    return None;
                }
                let data = read_small(&mut reader, length, &mut crc)?;
                header = Some(Header::parse(&data)?);
            }
            b"PLTE" => {
                let color = header.as_ref()?.color;
                if stage != 0
                    || palette.is_some()
                    || length % 3 != 0
                    || !(3..=768).contains(&length)
                {
                    return None;
                }
                let data = read_small(&mut reader, length, &mut crc)?;
                match color {
                    3 => {
                        palette = Some(data.chunks(3).map(|rgb| [rgb[0], rgb[1], rgb[2]]).collect())
                    }
                    // A suggested palette for a true-colour image: kept as it is.
                    2 | 6 => {
                        extra.update(kind);
                        extra.update(length.to_be_bytes());
                        extra.update(&data);
                    }
                    _ => return None,
                }
            }
            b"tRNS" => {
                let color = header.as_ref()?.color;
                if stage != 0 || trns.is_some() || length > 256 {
                    return None;
                }
                let data = read_small(&mut reader, length, &mut crc)?;
                let fits = match color {
                    0 => data.len() == 2,
                    2 => data.len() == 6,
                    3 => palette
                        .as_ref()
                        .is_some_and(|palette| data.len() <= palette.len()),
                    _ => false,
                };
                if !fits {
                    return None;
                }
                trns = Some(data);
            }
            b"IDAT" => {
                if stage == 2 {
                    return None;
                }
                if stage == 0 {
                    let header = header.clone()?;
                    if header.color == 3 && palette.is_none() {
                        return None;
                    }
                    pixels = Some(Pixels::new(header, palette.take(), trns.take())?);
                    stage = 1;
                }
                let decoder = pixels.as_mut()?;
                stream(&mut reader, length, &mut crc, |piece| decoder.feed(piece))?;
            }
            b"IEND" => {
                if length != 0 || stage == 0 {
                    return None;
                }
                check_crc(&mut reader, crc)?;
                // Nothing may follow the end.
                let mut more = [0u8; 1];
                if reader.read(&mut more).ok()? != 0 {
                    return None;
                }
                break;
            }
            // Text and time: what Blender and GIMP change on every run.
            b"tEXt" | b"zTXt" | b"iTXt" | b"tIME" => {
                stream(&mut reader, length, &mut crc, |_| Some(()))?;
            }
            // Animated PNG: only its first frame would be decoded.
            b"acTL" | b"fcTL" | b"fdAT" => return None,
            // A critical chunk it does not know changes the image.
            _ if kind[0].is_ascii_uppercase() => return None,
            _ => {
                extra.update(kind);
                extra.update(length.to_be_bytes());
                stream(&mut reader, length, &mut crc, |piece| {
                    extra.update(piece);
                    Some(())
                })?;
            }
        }
        if &kind != b"IEND" {
            check_crc(&mut reader, crc)?;
        }
    }
    let mut hash = pixels?.finish()?;
    hash.update(extra.finalize());
    Some(hex::encode(hash.finalize()))
}

#[derive(Clone, Debug)]
struct Header {
    width: u32,
    height: u32,
    depth: u8,
    color: u8,
    interlaced: bool,
}

impl Header {
    fn parse(data: &[u8]) -> Option<Header> {
        let width = u32::from_be_bytes(data[0..4].try_into().ok()?);
        let height = u32::from_be_bytes(data[4..8].try_into().ok()?);
        let (depth, color) = (data[8], data[9]);
        let allowed: &[u8] = match color {
            0 => &[1, 2, 4, 8, 16],
            2 | 4 | 6 => &[8, 16],
            3 => &[1, 2, 4, 8],
            _ => return None,
        };
        if width == 0
            || height == 0
            || width > 0x7fff_ffff
            || height > 0x7fff_ffff
            || !allowed.contains(&depth)
            || data[10] != 0
            || data[11] != 0
            || data[12] > 1
        {
            return None;
        }
        Some(Header {
            width,
            height,
            depth,
            color,
            interlaced: data[12] == 1,
        })
    }

    fn channels(&self) -> u64 {
        match self.color {
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 1,
        }
    }

    fn bits(&self) -> u64 {
        self.channels() * u64::from(self.depth)
    }

    fn row_bytes(&self, width: u64) -> u64 {
        (width * self.bits()).div_ceil(8)
    }

    /// Bytes of one pixel once unpacked: one per pixel below 8 bits.
    fn unit(&self) -> usize {
        (self.bits() as usize / 8).max(1)
    }
}

/// One Adam7 pass (or the whole image when not interlaced).
#[derive(Clone, Copy)]
struct Pass {
    x0: u64,
    y0: u64,
    dx: u64,
    dy: u64,
    width: u64,
    height: u64,
}

fn passes(header: &Header) -> Vec<Pass> {
    let (w, h) = (u64::from(header.width), u64::from(header.height));
    if !header.interlaced {
        return vec![Pass {
            x0: 0,
            y0: 0,
            dx: 1,
            dy: 1,
            width: w,
            height: h,
        }];
    }
    const ADAM7: [(u64, u64, u64, u64); 7] = [
        (0, 0, 8, 8),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ];
    ADAM7
        .iter()
        .map(|&(x0, y0, dx, dy)| Pass {
            x0,
            y0,
            dx,
            dy,
            width: if w > x0 { (w - x0).div_ceil(dx) } else { 0 },
            height: if h > y0 { (h - y0).div_ceil(dy) } else { 0 },
        })
        .filter(|pass| pass.width > 0 && pass.height > 0)
        .collect()
}

/// Inflates the image data and unfilters it row by row, hashing the
/// pixels in order (an interlaced image is put together first).
struct Pixels {
    header: Header,
    palette: Vec<[u8; 3]>,
    trns: Vec<u8>,
    inflater: Box<InflateState>,
    out: Vec<u8>,
    ended: bool,
    left: u64,
    passes: Vec<Pass>,
    pass: usize,
    row_in_pass: u64,
    row: Vec<u8>,
    filled: usize,
    previous: Vec<u8>,
    image: Option<Vec<u8>>,
    hash: Sha256,
}

impl Pixels {
    fn new(header: Header, palette: Option<Vec<[u8; 3]>>, trns: Option<Vec<u8>>) -> Option<Pixels> {
        let passes = passes(&header);
        let mut data = 0u64;
        for pass in &passes {
            let row = 1 + header.row_bytes(pass.width);
            if row > MAX_ROW_BYTES {
                return None;
            }
            data = data.checked_add(row.checked_mul(pass.height)?)?;
        }
        if data > MAX_DATA_BYTES {
            return None;
        }
        let image = if header.interlaced {
            let bytes = u64::from(header.width)
                .checked_mul(u64::from(header.height))?
                .checked_mul(header.unit() as u64)?;
            if bytes > MAX_IMAGE_BYTES {
                return None;
            }
            Some(vec![0u8; bytes as usize])
        } else {
            None
        };
        let mut hash = Sha256::new();
        hash.update(NAME);
        hash.update(header.width.to_be_bytes());
        hash.update(header.height.to_be_bytes());
        let first = header.row_bytes(passes[0].width) as usize;
        Some(Pixels {
            palette: palette.unwrap_or_default(),
            trns: trns.unwrap_or_default(),
            inflater: InflateState::new_boxed(DataFormat::Zlib),
            out: vec![0u8; PIECE],
            ended: false,
            left: data,
            row: vec![0u8; 1 + first],
            filled: 0,
            previous: vec![0u8; first],
            passes,
            pass: 0,
            row_in_pass: 0,
            image,
            hash,
            header,
        })
    }

    fn feed(&mut self, mut input: &[u8]) -> Option<()> {
        while !input.is_empty() {
            // Data after the end of the compressed stream.
            if self.ended {
                return None;
            }
            let mut out = std::mem::take(&mut self.out);
            let result = inflate(&mut self.inflater, input, &mut out, MZFlush::None);
            input = &input[result.bytes_consumed..];
            let taken = self.take(&out[..result.bytes_written]);
            self.out = out;
            taken?;
            match result.status {
                Ok(MZStatus::StreamEnd) => self.ended = true,
                Ok(_) => {}
                Err(MZError::Buf) if result.bytes_consumed == 0 && result.bytes_written == 0 => {
                    return None;
                }
                Err(MZError::Buf) => {}
                Err(_) => return None,
            }
        }
        Some(())
    }

    /// Takes decompressed bytes: never more than the image has.
    fn take(&mut self, mut data: &[u8]) -> Option<()> {
        if data.len() as u64 > self.left {
            return None;
        }
        self.left -= data.len() as u64;
        while !data.is_empty() {
            let need = self.row.len() - self.filled;
            let n = need.min(data.len());
            self.row[self.filled..self.filled + n].copy_from_slice(&data[..n]);
            self.filled += n;
            data = &data[n..];
            if self.filled == self.row.len() {
                self.row_done()?;
            }
        }
        Some(())
    }

    fn row_done(&mut self) -> Option<()> {
        let step = (self.header.bits() as usize / 8).max(1);
        let (filter, row) = self.row.split_first_mut()?;
        let up = &self.previous;
        match *filter {
            0 => {}
            1 => {
                for i in step..row.len() {
                    row[i] = row[i].wrapping_add(row[i - step]);
                }
            }
            2 => {
                for (byte, above) in row.iter_mut().zip(up) {
                    *byte = byte.wrapping_add(*above);
                }
            }
            3 => {
                for i in 0..row.len() {
                    let left = if i >= step { row[i - step] } else { 0 };
                    row[i] = row[i].wrapping_add(((u16::from(left) + u16::from(up[i])) / 2) as u8);
                }
            }
            4 => {
                for i in 0..row.len() {
                    let (left, upper_left) = if i >= step {
                        (row[i - step], up[i - step])
                    } else {
                        (0, 0)
                    };
                    row[i] = row[i].wrapping_add(paeth(left, up[i], upper_left));
                }
            }
            _ => return None,
        }
        let pass = self.passes[self.pass];
        let expanded = expand(&self.header, row, pass.width as usize);
        match &mut self.image {
            None => hash_row(
                &self.header,
                &self.palette,
                &self.trns,
                &expanded,
                &mut self.hash,
            )?,
            Some(image) => {
                let unit = self.header.unit();
                let width = u64::from(self.header.width);
                let y = pass.y0 + self.row_in_pass * pass.dy;
                for (i, pixel) in expanded.chunks(unit).enumerate() {
                    let x = pass.x0 + i as u64 * pass.dx;
                    let at = ((y * width + x) as usize) * unit;
                    image[at..at + unit].copy_from_slice(pixel);
                }
            }
        }
        std::mem::swap(&mut self.previous, &mut self.row);
        // `previous` now holds the filter byte first: drop it.
        self.previous.remove(0);
        self.row_in_pass += 1;
        if self.row_in_pass == pass.height {
            self.row_in_pass = 0;
            self.pass += 1;
            if let Some(next) = self.passes.get(self.pass) {
                let bytes = self.header.row_bytes(next.width) as usize;
                self.previous = vec![0u8; bytes];
                self.row = vec![0u8; 1 + bytes];
            }
        }
        if self.pass < self.passes.len() {
            let bytes = self.header.row_bytes(self.passes[self.pass].width) as usize;
            self.row.resize(1 + bytes, 0);
            if self.previous.len() != bytes {
                self.previous.resize(bytes, 0);
            }
        }
        self.filled = 0;
        Some(())
    }

    /// The pixel hash, once every row arrived and the stream ended.
    fn finish(mut self) -> Option<Sha256> {
        while !self.ended {
            let mut out = std::mem::take(&mut self.out);
            let result = inflate(&mut self.inflater, &[], &mut out, MZFlush::Finish);
            let taken = self.take(&out[..result.bytes_written]);
            self.out = out;
            taken?;
            match result.status {
                Ok(MZStatus::StreamEnd) => self.ended = true,
                Ok(_) if result.bytes_written > 0 => {}
                _ => return None,
            }
        }
        if self.left != 0 || self.pass != self.passes.len() {
            return None;
        }
        if let Some(image) = self.image.take() {
            let row = self.header.width as usize * self.header.unit();
            for line in image.chunks(row) {
                hash_row(
                    &self.header,
                    &self.palette,
                    &self.trns,
                    line,
                    &mut self.hash,
                )?;
            }
        }
        Some(self.hash)
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = (
        (p - i16::from(a)).abs(),
        (p - i16::from(b)).abs(),
        (p - i16::from(c)).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// An unfiltered row with one byte per pixel below 8 bits, as it is above.
fn expand(header: &Header, row: &[u8], width: usize) -> Vec<u8> {
    if header.depth >= 8 {
        return row[..width * header.unit()].to_vec();
    }
    let depth = usize::from(header.depth);
    let mask = (1u8 << depth) - 1;
    (0..width)
        .map(|i| {
            let bit = i * depth;
            (row[bit / 8] >> (8 - depth - bit % 8)) & mask
        })
        .collect()
}

/// Hashes one row of unpacked pixels as RGBA, 16 bits per channel.
fn hash_row(
    header: &Header,
    palette: &[[u8; 3]],
    trns: &[u8],
    row: &[u8],
    hash: &mut Sha256,
) -> Option<()> {
    let depth = header.depth;
    let scale = |value: u16| -> u16 {
        if depth == 16 {
            value
        } else {
            value * (65535 / ((1u16 << depth) - 1))
        }
    };
    let samples = header.channels() as usize;
    let size = if depth == 16 { 2 } else { 1 };
    let sample = |pixel: &[u8], i: usize| -> u16 {
        if depth == 16 {
            u16::from_be_bytes([pixel[2 * i], pixel[2 * i + 1]])
        } else {
            u16::from(pixel[i])
        }
    };
    let key = |i: usize| u16::from_be_bytes([trns[2 * i], trns[2 * i + 1]]);
    let mut out = Vec::with_capacity(row.len() / (samples * size) * 8);
    for pixel in row.chunks(samples * size) {
        let rgba: [u16; 4] = match header.color {
            0 => {
                let gray = sample(pixel, 0);
                let alpha = if !trns.is_empty() && key(0) == gray {
                    0
                } else {
                    65535
                };
                let gray = scale(gray);
                [gray, gray, gray, alpha]
            }
            2 => {
                let (r, g, b) = (sample(pixel, 0), sample(pixel, 1), sample(pixel, 2));
                let alpha = if !trns.is_empty() && (key(0), key(1), key(2)) == (r, g, b) {
                    0
                } else {
                    65535
                };
                [scale(r), scale(g), scale(b), alpha]
            }
            3 => {
                let index = usize::from(pixel[0]);
                let [r, g, b] = *palette.get(index)?;
                let alpha = trns
                    .get(index)
                    .map_or(65535, |alpha| u16::from(*alpha) * 257);
                [
                    u16::from(r) * 257,
                    u16::from(g) * 257,
                    u16::from(b) * 257,
                    alpha,
                ]
            }
            4 => {
                let gray = scale(sample(pixel, 0));
                [gray, gray, gray, scale(sample(pixel, 1))]
            }
            _ => [
                scale(sample(pixel, 0)),
                scale(sample(pixel, 1)),
                scale(sample(pixel, 2)),
                scale(sample(pixel, 3)),
            ],
        };
        for channel in rgba {
            out.extend_from_slice(&channel.to_be_bytes());
        }
    }
    hash.update(&out);
    Some(())
}

fn read_u32(reader: &mut impl Read) -> Option<u32> {
    let mut bytes = [0u8; 4];
    reader.read_exact(&mut bytes).ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn read_small(reader: &mut impl Read, length: u32, crc: &mut Crc) -> Option<Vec<u8>> {
    let mut data = vec![0u8; length as usize];
    reader.read_exact(&mut data).ok()?;
    crc.update(&data);
    Some(data)
}

/// Reads `length` bytes in pieces, without holding them all.
fn stream(
    reader: &mut impl Read,
    length: u32,
    crc: &mut Crc,
    mut sink: impl FnMut(&[u8]) -> Option<()>,
) -> Option<()> {
    let mut left = length as usize;
    let mut piece = vec![0u8; PIECE.min(left)];
    while left > 0 {
        let n = PIECE.min(left);
        reader.read_exact(&mut piece[..n]).ok()?;
        crc.update(&piece[..n]);
        sink(&piece[..n])?;
        left -= n;
    }
    Some(())
}

fn check_crc(reader: &mut impl Read, crc: Crc) -> Option<()> {
    (read_u32(reader)? == crc.finish()).then_some(())
}

/// CRC-32 of PNG chunks (ISO 3309), as the PNG specification gives it.
struct Crc(u32);

impl Crc {
    fn new() -> Crc {
        Crc(0xffff_ffff)
    }

    fn update(&mut self, data: &[u8]) {
        static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
        let table = TABLE.get_or_init(|| {
            let mut table = [0u32; 256];
            for (n, slot) in table.iter_mut().enumerate() {
                let mut c = n as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xedb8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
                *slot = c;
            }
            table
        });
        for &byte in data {
            self.0 = table[((self.0 ^ u32::from(byte)) & 0xff) as usize] ^ (self.0 >> 8);
        }
    }

    fn finish(&self) -> u32 {
        self.0 ^ 0xffff_ffff
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tiny PNG writer for the tests: 8-bit samples, any filter for all
    /// rows (5: each row a different one), optional Adam7 and extra chunks.
    pub(crate) struct Png {
        pub width: u32,
        pub height: u32,
        pub color: u8,
        pub depth: u8,
        /// Unpacked samples, row after row (bytes as the depth packs them).
        pub rows: Vec<Vec<u8>>,
        pub interlaced: bool,
        pub filter: u8,
        pub level: u8,
        pub before: Vec<(&'static [u8; 4], Vec<u8>)>,
        pub after: Vec<(&'static [u8; 4], Vec<u8>)>,
    }

    impl Png {
        pub(crate) fn rgba(width: u32, height: u32, seed: u8) -> Png {
            let rows = (0..height)
                .map(|y| {
                    (0..width * 4)
                        .map(|i| {
                            (i as u8)
                                .wrapping_mul(31)
                                .wrapping_add(y as u8 * 7)
                                .wrapping_add(seed)
                        })
                        .collect()
                })
                .collect();
            Png {
                width,
                height,
                color: 6,
                depth: 8,
                rows,
                interlaced: false,
                filter: 0,
                level: 6,
                before: Vec::new(),
                after: Vec::new(),
            }
        }

        fn bpp(&self) -> usize {
            let channels = match self.color {
                2 => 3,
                4 => 2,
                6 => 4,
                _ => 1,
            };
            (channels * usize::from(self.depth) / 8).max(1)
        }

        fn filtered(&self, rows: &[Vec<u8>]) -> Vec<u8> {
            let step = self.bpp();
            let mut out = Vec::new();
            let mut previous: Vec<u8> = vec![0; rows.first().map_or(0, Vec::len)];
            for (n, row) in rows.iter().enumerate() {
                let filter = if self.filter == 5 {
                    (n % 5) as u8
                } else {
                    self.filter
                };
                out.push(filter);
                for i in 0..row.len() {
                    let left = if i >= step { row[i - step] } else { 0 };
                    let up = previous[i];
                    let upper_left = if i >= step { previous[i - step] } else { 0 };
                    let predicted = match filter {
                        0 => 0,
                        1 => left,
                        2 => up,
                        3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                        _ => paeth(left, up, upper_left),
                    };
                    out.push(row[i].wrapping_sub(predicted));
                }
                previous = row.clone();
            }
            out
        }

        /// The raw (filtered, uncompressed) image data.
        pub(crate) fn data(&self) -> Vec<u8> {
            if !self.interlaced {
                return self.filtered(&self.rows);
            }
            let header = Header {
                width: self.width,
                height: self.height,
                depth: self.depth,
                color: self.color,
                interlaced: true,
            };
            let unit = self.bpp();
            let mut out = Vec::new();
            for pass in passes(&header) {
                let rows: Vec<Vec<u8>> = (0..pass.height)
                    .map(|r| {
                        let y = (pass.y0 + r * pass.dy) as usize;
                        (0..pass.width)
                            .flat_map(|i| {
                                let x = (pass.x0 + i * pass.dx) as usize;
                                self.rows[y][x * unit..(x + 1) * unit].to_vec()
                            })
                            .collect()
                    })
                    .collect();
                out.extend(self.filtered(&rows));
            }
            out
        }

        pub(crate) fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend((data.len() as u32).to_be_bytes());
            out.extend(kind);
            out.extend(data);
            let mut crc = Crc::new();
            crc.update(kind);
            crc.update(data);
            out.extend(crc.finish().to_be_bytes());
        }

        pub(crate) fn encode_with(&self, data: &[u8]) -> Vec<u8> {
            let mut out = SIGNATURE.to_vec();
            let mut ihdr = Vec::new();
            ihdr.extend(self.width.to_be_bytes());
            ihdr.extend(self.height.to_be_bytes());
            ihdr.extend([self.depth, self.color, 0, 0, u8::from(self.interlaced)]);
            Png::chunk(&mut out, b"IHDR", &ihdr);
            for (kind, data) in &self.before {
                Png::chunk(&mut out, kind, data);
            }
            let compressed = miniz_oxide::deflate::compress_to_vec_zlib(data, self.level);
            // Split in two IDAT chunks, as encoders do.
            let half = compressed.len() / 2;
            Png::chunk(&mut out, b"IDAT", &compressed[..half]);
            Png::chunk(&mut out, b"IDAT", &compressed[half..]);
            for (kind, data) in &self.after {
                Png::chunk(&mut out, kind, data);
            }
            Png::chunk(&mut out, b"IEND", &[]);
            out
        }

        pub(crate) fn encode(&self) -> Vec<u8> {
            self.encode_with(&self.data())
        }
    }

    fn of(bytes: &[u8]) -> Option<String> {
        digest(bytes)
    }

    #[test]
    fn text_time_compression_and_filters_do_not_count() {
        let plain = Png::rgba(37, 23, 1);
        let base = of(&plain.encode()).expect("a valid PNG");
        let mut other = Png::rgba(37, 23, 1);
        other.level = 0;
        other.filter = 5;
        other
            .before
            .push((b"tEXt", b"Date\x002026-12-23 01:00".to_vec()));
        other.after.push((b"tIME", vec![7, 234, 12, 23, 1, 0, 0]));
        other.after.push((
            b"zTXt",
            b"RenderTime\x00\x00x\x9c\x03\x00\x00\x00\x00\x01".to_vec(),
        ));
        assert_ne!(plain.encode(), other.encode());
        assert_eq!(of(&other.encode()).as_deref(), Some(base.as_str()));
        for filter in 1..=4 {
            let mut again = Png::rgba(37, 23, 1);
            again.filter = filter;
            again.level = 9;
            assert_eq!(
                of(&again.encode()).as_deref(),
                Some(base.as_str()),
                "filter {filter}"
            );
        }
    }

    #[test]
    fn interlacing_and_palettes_give_the_same_pixels() {
        let plain = Png::rgba(19, 13, 4);
        let base = of(&plain.encode()).unwrap();
        let mut interlaced = Png::rgba(19, 13, 4);
        interlaced.interlaced = true;
        interlaced.filter = 5;
        assert_eq!(of(&interlaced.encode()).as_deref(), Some(base.as_str()));

        // Four colours with transparency: as a palette and as RGBA.
        let colors: [[u8; 4]; 4] = [
            [255, 0, 0, 255],
            [0, 255, 0, 128],
            [0, 0, 255, 0],
            [9, 9, 9, 255],
        ];
        let index = |x: u32, y: u32| ((x + 2 * y) % 4) as usize;
        let mut rgba = Png::rgba(9, 5, 0);
        rgba.rows = (0..5)
            .map(|y| (0..9).flat_map(|x| colors[index(x, y)]).collect())
            .collect();
        let mut indexed = Png::rgba(9, 5, 0);
        indexed.color = 3;
        indexed.rows = (0..5)
            .map(|y| (0..9).map(|x| index(x, y) as u8).collect())
            .collect();
        indexed.before.push((
            b"PLTE",
            colors.iter().flat_map(|c| [c[0], c[1], c[2]]).collect(),
        ));
        indexed
            .before
            .push((b"tRNS", colors.iter().map(|c| c[3]).collect()));
        assert_eq!(of(&indexed.encode()), of(&rgba.encode()));
        assert!(of(&indexed.encode()).is_some());

        // 2-bit gray and the same gray at 8 bits (scaled exactly).
        let mut low = Png::rgba(10, 3, 0);
        low.color = 0;
        low.depth = 2;
        low.rows = (0..3)
            .map(|y| {
                let values: Vec<u8> = (0..10).map(|x| ((x + y) % 4) as u8).collect();
                values
                    .chunks(4)
                    .map(|four| {
                        four.iter()
                            .enumerate()
                            .fold(0u8, |byte, (i, v)| byte | (v << (6 - 2 * i)))
                    })
                    .collect()
            })
            .collect();
        let mut high = Png::rgba(10, 3, 0);
        high.color = 0;
        high.rows = (0..3)
            .map(|y| (0..10).map(|x| ((x + y) % 4) as u8 * 85).collect())
            .collect();
        assert_eq!(of(&low.encode()), of(&high.encode()));
        assert!(of(&low.encode()).is_some());
    }

    #[test]
    fn another_pixel_size_or_colour_space_counts() {
        let base = of(&Png::rgba(16, 8, 2).encode()).unwrap();
        let mut pixel = Png::rgba(16, 8, 2);
        pixel.rows[3][17] ^= 1;
        assert_ne!(of(&pixel.encode()).unwrap(), base);
        // The same bytes as 8 × 16.
        let mut shape = Png::rgba(16, 8, 2);
        shape.width = 8;
        shape.height = 16;
        shape.rows = shape.rows.concat().chunks(32).map(<[u8]>::to_vec).collect();
        assert_ne!(of(&shape.encode()).unwrap(), base);
        let mut gamma = Png::rgba(16, 8, 2);
        gamma
            .before
            .push((b"gAMA", 45455u32.to_be_bytes().to_vec()));
        assert_ne!(of(&gamma.encode()).unwrap(), base);
    }

    #[test]
    fn malformed_files_are_left_to_byte_comparison() {
        let good = Png::rgba(12, 6, 3).encode();
        assert!(of(&good).is_some());
        // A changed byte anywhere: a CRC, the compressed data or the header.
        for at in [10, 20, 33, 40, good.len() - 20, good.len() - 1] {
            let mut bad = good.clone();
            bad[at] ^= 0x40;
            assert_eq!(of(&bad), None, "byte {at}");
        }
        assert_eq!(of(&good[..good.len() - 5]), None, "truncated");
        let mut trailing = good.clone();
        trailing.push(0);
        assert_eq!(of(&trailing), None, "bytes after IEND");
        assert_eq!(of(b"not a png"), None);

        let png = Png::rgba(12, 6, 3);
        let mut data = png.data();
        data[0] = 9;
        assert_eq!(of(&png.encode_with(&data)), None, "unknown filter");
        let data = png.data();
        assert_eq!(
            of(&png.encode_with(&data[..data.len() - 1])),
            None,
            "one byte short"
        );
        let mut longer = data.clone();
        longer.push(0);
        assert_eq!(of(&png.encode_with(&longer)), None, "one byte more");

        let mut indexed = Png::rgba(4, 1, 0);
        indexed.color = 3;
        indexed.rows = vec![vec![0, 1, 2, 3]];
        indexed.before.push((b"PLTE", vec![0; 9]));
        assert_eq!(of(&indexed.encode()), None, "palette index out of range");
        let mut animated = Png::rgba(4, 4, 0);
        animated
            .before
            .push((b"acTL", vec![0, 0, 0, 1, 0, 0, 0, 0]));
        assert_eq!(of(&animated.encode()), None, "animated");
        let mut critical = Png::rgba(4, 4, 0);
        critical.before.push((b"ABCD", vec![1]));
        assert_eq!(of(&critical.encode()), None, "unknown critical chunk");
    }

    #[test]
    fn a_compression_bomb_or_a_huge_image_stops_early() {
        // 1 × 1 pixel, but 50 MB of zeros behind it.
        let tiny = Png::rgba(1, 1, 0);
        let started = std::time::Instant::now();
        assert_eq!(of(&tiny.encode_with(&vec![0u8; 50 << 20])), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        // An interlaced image larger than the limit is never put together.
        let mut huge = Png::rgba(1, 1, 0);
        huge.width = 60_000;
        huge.height = 60_000;
        huge.interlaced = true;
        assert_eq!(of(&huge.encode_with(&[0u8; 16])), None);
        // Declared image data over 1 GiB, though each row fits: refused
        // before reading any; just under it, accepted.
        let header = |height| Header {
            width: 16_000,
            height,
            depth: 8,
            color: 6,
            interlaced: false,
        };
        assert!(Pixels::new(header(16_800), None, None).is_none());
        assert!(Pixels::new(header(16_700), None, None).is_some());
        // A row larger than the limit.
        let mut wide = Png::rgba(1, 1, 0);
        wide.width = 0x7fff_ffff;
        assert_eq!(of(&wide.encode_with(&[0u8; 16])), None);
    }

    /// Hardware check on real files (a `.zst` is read through zstd, as the
    /// Master reads its store): FUSION_PNG_FILES=a.png:b.png.zst cargo test
    /// --release -p fusion-master --lib png_files -- --ignored --nocapture
    #[test]
    #[ignore]
    fn png_files() {
        let files = std::env::var("FUSION_PNG_FILES").unwrap_or_default();
        for path in files.split(':').filter(|path| !path.is_empty()) {
            let start = std::time::Instant::now();
            let file = std::fs::File::open(path).unwrap();
            let found = if path.ends_with(".zst") {
                digest(zstd::stream::read::Decoder::new(file).unwrap())
            } else {
                digest(std::io::BufReader::new(file))
            };
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            println!(
                "{path}\t{ms:.1} ms\t{}",
                found.as_deref().unwrap_or("None (bytes)")
            );
        }
    }

    #[test]
    fn a_thousand_one_byte_changes_never_match() {
        // As E7: change one sample of the image, encode again; the digest
        // must always change.
        let base = Png::rgba(24, 16, 5);
        let original = of(&base.encode()).unwrap();
        let mut state = 0x2545_f491_u32;
        for _ in 0..1000 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let mut changed = Png::rgba(24, 16, 5);
            let y = (state as usize) % 16;
            let i = (state as usize >> 8) % (24 * 4);
            let delta = 1 + (state >> 20) as u8 % 255;
            changed.rows[y][i] = changed.rows[y][i].wrapping_add(delta);
            changed.filter = (state % 6) as u8;
            assert_ne!(of(&changed.encode()).unwrap(), original);
        }
    }
}
