//! Images in the formats of a GPU.

use ugv_frames::{Content, Format, measure};

/// Mixes numbers. Integer only.
pub fn hash(a: u64, b: u64, c: u64) -> u64 {
    let mut z = a ^ b.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ c.wrapping_mul(0xd1b5_4a32_d192_ed03);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// From 0 to 1.
pub fn unit(hash: u64) -> f32 {
    (hash >> 40) as f32 / 16_777_216.0
}

pub fn noise(seed: u64, x: usize, y: usize, i: u64) -> f32 {
    unit(hash(seed, (y * 65536 + x) as u64, i))
}

pub fn norm(v: [f32; 3]) -> [f32; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    v.map(|c| c / length)
}

/// An image that holds only values that its format can hold.
#[derive(Clone)]
pub struct Image {
    pub format: Format,
    pub width: usize,
    pub height: usize,
    pixels: Vec<[f32; 4]>,
}

/// The bits of a float without a sign, with 5 bits for the exponent. Rounds down.
fn small_float(value: f32, bits: u32) -> u32 {
    let infinite = 31 << bits;
    if value.is_nan() {
        return infinite | 1;
    }
    if value <= 0.0 {
        return 0;
    }
    if value >= 65536.0 {
        return infinite;
    }
    let (exponent, mantissa) = (value.to_bits() >> 23, value.to_bits() & 0x7f_ffff);
    if exponent < 113 {
        return (value * 16384.0 * (1_u32 << bits) as f32) as u32;
    }
    (exponent - 112) << bits | mantissa >> (23 - bits)
}

fn encode(format: Format, pixel: [f32; 4]) -> [u8; 8] {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u64;
    let bits = match format {
        Format::R8 => byte(pixel[0]),
        Format::Rgba8 => (0..4).map(|i| byte(pixel[i]) << (8 * i)).sum(),
        Format::Rgb10a2 => unreachable!("no texture has this format"),
        Format::R11g11b10f => {
            let [r, g, b] = [(0, 6), (1, 6), (2, 5)].map(|(i, bits)| small_float(pixel[i], bits));
            u64::from(r | g << 11 | b << 22)
        }
        Format::Rgba16f => {
            let half = |v: f32| small_float(v.abs(), 10) | u32::from(v < 0.0) << 15;
            (0..4).map(|i| u64::from(half(pixel[i])) << (16 * i)).sum()
        }
        Format::R32f => u64::from(pixel[0].to_bits()),
    };
    bits.to_le_bytes()
}

impl Image {
    pub fn new(format: Format, width: usize, height: usize) -> Self {
        Self {
            format,
            width,
            height,
            pixels: vec![[0.0; 4]; width * height],
        }
    }

    pub fn draw(
        format: Format,
        width: usize,
        height: usize,
        shader: impl Fn(usize, usize) -> [f32; 4],
    ) -> Self {
        let mut image = Self::new(format, width, height);
        for y in 0..height {
            for x in 0..width {
                image.put(x, y, shader(x, y));
            }
        }
        image
    }

    pub fn put(&mut self, x: usize, y: usize, pixel: [f32; 4]) {
        let mut stored = self
            .format
            .decode(&encode(self.format, pixel))
            .map(|v| v as f32);
        if self.format.channels() == 1 {
            stored = [stored[0]; 4];
        } else if self.format.channels() == 3 {
            stored[3] = 1.0;
        }
        self.pixels[y * self.width + x] = stored;
    }

    pub fn at(&self, x: usize, y: usize) -> [f32; 4] {
        self.pixels[y * self.width + x]
    }

    /// The nearest pixel, from 0 to 1 over the whole image.
    pub fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let place = |at: f32, size: usize| ((at.max(0.0) * size as f32) as usize).min(size - 1);
        self.at(place(u, self.width), place(v, self.height))
    }

    /// Between four pixels.
    pub fn smooth(&self, u: f32, v: f32) -> [f32; 4] {
        let place = |at: f32, size: usize| {
            let at = (at * size as f32 - 0.5).clamp(0.0, (size - 1) as f32);
            let low = at as usize;
            (low, (low + 1).min(size - 1), at - low as f32)
        };
        let (x, right, a) = place(u, self.width);
        let (y, below, b) = place(v, self.height);
        let mix =
            |p: [f32; 4], q: [f32; 4], t: f32| [0, 1, 2, 3].map(|i| p[i] * (1.0 - t) + q[i] * t);
        let top = mix(self.at(x, y), self.at(right, y), a);
        mix(top, mix(self.at(x, below), self.at(right, below), a), b)
    }

    pub fn all(&self) -> [usize; 4] {
        [0, 0, self.width, self.height]
    }

    /// One of four tiles.
    pub fn tile(&self, tile: usize) -> [usize; 4] {
        let [w, h] = [self.width / 2, self.height / 2];
        [tile % 2 * w, tile / 2 * h, w, h]
    }

    fn bytes(&self, [left, top, w, h]: [usize; 4]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(w * h * self.format.bytes());
        for y in top..top + h {
            for x in left..left + w {
                bytes.extend(&encode(self.format, self.at(x, y))[..self.format.bytes()]);
            }
        }
        bytes
    }

    pub fn measure(&self, area: [usize; 4]) -> Content {
        let row = area[2] * self.format.bytes();
        measure(self.format, area[2], area[3], row, &self.bytes(area)).unwrap()
    }

    /// Tells whether two images are the same.
    pub fn hash(&self) -> u64 {
        self.bytes(self.all())
            .iter()
            .fold(7, |h, byte| hash(h, u64::from(*byte), 3))
    }

    /// What is in this image if another one was written into its memory.
    pub fn filled_from(&self, other: &Self) -> Self {
        let (mut bytes, old) = (other.bytes(other.all()), self.bytes(self.all()));
        if bytes.len() < old.len() {
            bytes.extend(&old[bytes.len()..]);
        }
        let size = self.format.bytes();
        Self::draw(self.format, self.width, self.height, |x, y| {
            let at = (y * self.width + x) * size;
            let pixel = self.format.decode(&bytes[at..at + size]).map(|v| v as f32);
            if self.format.channels() == 1 {
                [pixel[0]; 4]
            } else {
                pixel
            }
        })
    }
}

/// Faults of a helper who does not know the comparison.
pub fn unforeseen(_number: usize, _new: &mut Image, _area: [usize; 4], _old: &Image) {}
