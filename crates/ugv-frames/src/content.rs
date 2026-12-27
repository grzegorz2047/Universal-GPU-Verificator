//! What is known about the content of a texture, and how to measure it.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The grid has so many columns and rows.
pub(crate) const CELLS: usize = 16;

/// Figures for the content of a part of a texture. `docs/FRAMES.md` defines each of them.
///
/// Lists have one entry for each channel. Everything is optional.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Content {
    /// How many pixels were measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixels: Option<u64>,
    /// The lowest finite value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lowest: Option<Vec<Option<f64>>>,
    /// The highest finite value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highest: Option<Vec<Option<f64>>>,
    /// The mean of the finite values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mean: Option<Vec<Option<f64>>>,
    /// How many values are NaN.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nan: Option<Vec<u64>>,
    /// How many values are infinite.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub infinite: Option<Vec<u64>>,
    /// How many values are finite and less than 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub negative: Option<Vec<u64>>,
    /// The most frequent pixel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub common: Option<Common>,
    /// 16 x 16 means for each channel, row by row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grid: Option<Vec<Vec<Option<f64>>>>,
    /// The mean difference between neighbours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neighbours: Option<Vec<Option<f64>>>,
    /// A hash of the bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

/// The most frequent pixel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Common {
    /// Its channels. Nothing stands for a value that is not finite.
    pub value: Vec<Option<f64>>,
    /// The share of all pixels that are equal to it, from 0 to 1.
    pub share: f64,
}

impl Content {
    /// How long the lists are.
    pub(crate) fn lists(&self) -> [(&'static str, Option<usize>); 9] {
        [
            ("lowest", self.lowest.as_ref().map(Vec::len)),
            ("highest", self.highest.as_ref().map(Vec::len)),
            ("mean", self.mean.as_ref().map(Vec::len)),
            ("nan", self.nan.as_ref().map(Vec::len)),
            ("infinite", self.infinite.as_ref().map(Vec::len)),
            ("negative", self.negative.as_ref().map(Vec::len)),
            ("common", self.common.as_ref().map(|c| c.value.len())),
            ("grid", self.grid.as_ref().map(Vec::len)),
            ("neighbours", self.neighbours.as_ref().map(Vec::len)),
        ]
    }

    /// Says what does not fit together.
    pub(crate) fn check(&self) -> Result<(), String> {
        let lists = self.lists();
        let mut given = lists
            .iter()
            .filter_map(|(name, len)| len.map(|len| (*name, len)));
        if let Some((first, channels)) = given.next() {
            if channels == 0 || channels > 4 {
                return Err(format!(
                    "`{first}` needs one entry for each of 1 to 4 channels"
                ));
            }
            if let Some((other, len)) = given.find(|(_, len)| *len != channels) {
                return Err(format!(
                    "`{first}` has {channels} channels, but `{other}` has {len}"
                ));
            }
        }
        let grids = self.grid.iter().flatten();
        if let Some(grid) = grids.into_iter().find(|grid| grid.len() != CELLS * CELLS) {
            return Err(format!(
                "a `grid` has 256 means for each channel, not {}",
                grid.len()
            ));
        }
        if let Some(common) = &self.common
            && !(0.0..=1.0).contains(&common.share)
        {
            return Err("the `share` of `common` is from 0 to 1".to_owned());
        }
        for (name, counts) in [
            ("nan", &self.nan),
            ("infinite", &self.infinite),
            ("negative", &self.negative),
        ] {
            let Some(most) = counts.as_ref().and_then(|counts| counts.iter().max()) else {
                continue;
            };
            match self.pixels {
                None => return Err(format!("`{name}` needs `pixels`, to know the share")),
                Some(pixels) if pixels < *most => {
                    return Err(format!(
                        "`{name}` counts more values than there are `pixels`"
                    ));
                }
                Some(_) => {}
            }
        }
        for (low, high) in self
            .lowest
            .iter()
            .flatten()
            .zip(self.highest.iter().flatten())
        {
            if let (Some(low), Some(high)) = (low, high)
                && low > high
            {
                return Err("`lowest` is higher than `highest`".to_owned());
            }
        }
        Ok(())
    }
}

/// The formats that [`measure`] knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// One channel of 8 bits, from 0 to 1.
    R8,
    /// Four channels of 8 bits, from 0 to 1.
    Rgba8,
    /// 10 bits for red, green and blue, from the lowest bit on, and 2 for alpha, from 0 to 1.
    Rgb10a2,
    /// Floats without a sign: 11 bits for red and green, from the lowest bit on, and 10 for blue.
    R11g11b10f,
    /// Four floats of 16 bits.
    Rgba16f,
    /// One float of 32 bits, also for depth.
    R32f,
}

impl Format {
    /// Bytes for each pixel.
    pub fn bytes(self) -> usize {
        match self {
            Self::R8 => 1,
            Self::Rgba8 | Self::Rgb10a2 | Self::R11g11b10f | Self::R32f => 4,
            Self::Rgba16f => 8,
        }
    }

    /// Channels of each pixel.
    pub fn channels(self) -> usize {
        match self {
            Self::R8 | Self::R32f => 1,
            Self::R11g11b10f => 3,
            Self::Rgba8 | Self::Rgb10a2 | Self::Rgba16f => 4,
        }
    }

    /// The values that a shader reads. Channels that the format does not have stay 0.
    pub fn decode(self, pixel: &[u8]) -> [f64; 4] {
        let word = |at: usize| u32::from(pixel[at]) | u32::from(pixel[at + 1]) << 8;
        let mut out = [0.0; 4];
        match self {
            Self::R8 => out[0] = f64::from(pixel[0]) / 255.0,
            Self::Rgba8 => {
                for (out, byte) in out.iter_mut().zip(pixel) {
                    *out = f64::from(*byte) / 255.0;
                }
            }
            Self::Rgb10a2 => {
                let bits = word(0) | word(2) << 16;
                for (i, out) in out.iter_mut().take(3).enumerate() {
                    *out = f64::from(bits >> (10 * i) & 1023) / 1023.0;
                }
                out[3] = f64::from(bits >> 30) / 3.0;
            }
            Self::R11g11b10f => {
                let bits = word(0) | word(2) << 16;
                out[0] = small_float(bits & 0x7ff, 6);
                out[1] = small_float(bits >> 11 & 0x7ff, 6);
                out[2] = small_float(bits >> 22, 5);
            }
            Self::Rgba16f => {
                for (i, out) in out.iter_mut().enumerate() {
                    let bits = word(2 * i);
                    let value = small_float(bits & 0x7fff, 10);
                    *out = if bits >> 15 == 1 { -value } else { value };
                }
            }
            Self::R32f => out[0] = f64::from(f32::from_bits(word(0) | word(2) << 16)),
        }
        out
    }
}

/// A float without a sign, with 5 bits for the exponent and `bits` for the mantissa.
fn small_float(value: u32, bits: u32) -> f64 {
    let one = 1_u32 << bits;
    let (exponent, mantissa) = (value >> bits, value & (one - 1));
    match (exponent, mantissa) {
        (0, _) => f64::from(mantissa) / f64::from(one) / 16384.0,
        (31, 0) => f64::INFINITY,
        (31, _) => f64::NAN,
        _ => f64::from(one + mantissa) / f64::from(one) * f64::from(1_u32 << exponent) / 32768.0,
    }
}

/// The part of `size` that cell `i` covers.
fn cell(i: usize, size: usize) -> std::ops::Range<usize> {
    let from = i * size / CELLS;
    from..((i + 1) * size / CELLS).max(from + 1)
}

/// The values of a channel, summed up.
#[derive(Clone, Copy, Default)]
struct Sum {
    sum: f64,
    count: u64,
}

impl Sum {
    fn add(&mut self, value: f64) {
        self.sum += value;
        self.count += 1;
    }

    fn mean(self) -> Option<f64> {
        (self.count > 0).then_some(self.sum / self.count as f64)
    }
}

/// Computes all figures from rows of pixels. Each row takes `row_bytes`, of which the ones
/// after its last pixel are ignored.
///
/// # Errors
///
/// If there are no pixels or too few bytes.
pub fn measure(
    format: Format,
    width: usize,
    height: usize,
    row_bytes: usize,
    bytes: &[u8],
) -> Result<Content, String> {
    let row = width * format.bytes();
    if width == 0 || height == 0 {
        return Err("there are no pixels".to_owned());
    }
    if row_bytes < row || bytes.len() < (height - 1) * row_bytes + row {
        return Err(format!(
            "{width} x {height} pixels of {} bytes do not fit into rows of {row_bytes} bytes and \
             {} in all",
            format.bytes(),
            bytes.len()
        ));
    }
    let channels = format.channels();
    let mut pixels: Vec<[f64; 4]> = Vec::with_capacity(width * height);
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for y in 0..height {
        let row = &bytes[y * row_bytes..][..row];
        for byte in row {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
        }
        pixels.extend(row.chunks_exact(format.bytes()).map(|p| format.decode(p)));
    }
    // A pixel, the first place where it occurs, and how often.
    let mut counts: HashMap<[u64; 4], (usize, u64)> = HashMap::new();
    for (i, pixel) in pixels.iter().enumerate() {
        // The same for all values that are not finite, and for 0 with both signs.
        let key = pixel.map(|v| {
            if v.is_finite() {
                (v + 0.0).to_bits()
            } else {
                u64::MAX
            }
        });
        counts.entry(key).or_insert((i, 0)).1 += 1;
    }
    let most = counts
        .values()
        .max_by_key(|(first, count)| (*count, usize::MAX - first));
    let &(first, count) = most.expect("there is a pixel");
    let finite = |value: f64| value.is_finite().then_some(value + 0.0);
    let total = pixels.len() as u64;
    let mut content = Content {
        pixels: Some(total),
        common: Some(Common {
            value: pixels[first][..channels]
                .iter()
                .map(|v| finite(*v))
                .collect(),
            share: count as f64 / total as f64,
        }),
        hash: Some(format!("{hash:016x}")),
        ..Content::default()
    };
    for channel in 0..channels {
        let at = |x: usize, y: usize| pixels[y * width + x][channel];
        let values = || pixels.iter().map(|pixel| pixel[channel]);
        let (mut all, mut steps) = (Sum::default(), Sum::default());
        for value in values().filter(|v| v.is_finite()) {
            all.add(value);
        }
        let mut step = |a: f64, b: f64| {
            if a.is_finite() && b.is_finite() {
                steps.add((a - b).abs());
            }
        };
        for y in 0..height {
            for x in 0..width {
                if x + 1 < width {
                    step(at(x, y), at(x + 1, y));
                }
                if y + 1 < height {
                    step(at(x, y), at(x, y + 1));
                }
            }
        }
        let grid = (0..CELLS * CELLS).map(|i| {
            let mut sum = Sum::default();
            for y in cell(i / CELLS, height) {
                for x in cell(i % CELLS, width) {
                    if at(x, y).is_finite() {
                        sum.add(at(x, y));
                    }
                }
            }
            sum.mean()
        });
        let count = |what: fn(f64) -> bool| values().filter(|v| what(*v)).count() as u64;
        let extreme = |better: fn(f64, f64) -> f64| values().filter_map(finite).reduce(better);
        content.nan.get_or_insert_default().push(count(f64::is_nan));
        let infinite = count(f64::is_infinite);
        content.infinite.get_or_insert_default().push(infinite);
        let negative = count(|v| v.is_finite() && v < 0.0);
        content.negative.get_or_insert_default().push(negative);
        content
            .lowest
            .get_or_insert_default()
            .push(extreme(f64::min));
        content
            .highest
            .get_or_insert_default()
            .push(extreme(f64::max));
        content.mean.get_or_insert_default().push(all.mean());
        content
            .neighbours
            .get_or_insert_default()
            .push(steps.mean());
        content.grid.get_or_insert_default().push(grid.collect());
    }
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(format: Format, pixel: &[u8]) -> Vec<f64> {
        format.decode(pixel)[..format.channels()].to_vec()
    }

    #[test]
    fn each_format_is_decoded() {
        assert_eq!(decode(Format::R8, &[51]), [0.2]);
        assert_eq!(
            decode(Format::Rgba8, &[0, 255, 51, 102]),
            [0.0, 1.0, 0.2, 0.4]
        );
        let bits = 1023_u32 | 341 << 20 | 1 << 30;
        let ten = decode(Format::Rgb10a2, &bits.to_le_bytes());
        assert_eq!(ten, [1.0, 0.0, 1.0 / 3.0, 1.0 / 3.0]);
        // 1.0, 1.5 and the smallest one that is not 0.
        let bits = 0x3c0_u32 | (0x3c0 | 0x20) << 11 | 1 << 22;
        let small = decode(Format::R11g11b10f, &bits.to_le_bytes());
        assert_eq!(small, [1.0, 1.5, 1.0 / 32.0 / 16384.0]);
        let halves = [0x3c00_u16, 0xc000, 0x7bff, 0x7c00].map(u16::to_le_bytes);
        let halves = decode(Format::Rgba16f, &halves.concat());
        assert_eq!(halves, [1.0, -2.0, 65504.0, f64::INFINITY]);
        assert_eq!(
            decode(Format::R32f, &0.1_f32.to_le_bytes()),
            [f64::from(0.1_f32)]
        );
        assert!(small_float(31 << 6 | 1, 6).is_nan());
    }

    #[test]
    fn the_figures_are_those_of_the_document() {
        let values = [1.0, -0.0, f32::NAN, 0.0, -3.0, f32::INFINITY];
        // Three columns, two rows, and one more value at the end of each row.
        let mut bytes = Vec::new();
        for row in values.chunks(3) {
            bytes.extend(row.iter().flat_map(|v| v.to_le_bytes()));
            bytes.extend(99.0_f32.to_le_bytes());
        }
        let content = measure(Format::R32f, 3, 2, 16, &bytes).unwrap();
        assert_eq!(content.pixels, Some(6));
        assert_eq!(content.nan, Some(vec![1]));
        assert_eq!(content.infinite, Some(vec![1]));
        assert_eq!(content.negative, Some(vec![1]));
        assert_eq!(content.lowest, Some(vec![Some(-3.0)]));
        assert_eq!(content.highest, Some(vec![Some(1.0)]));
        assert_eq!(content.mean, Some(vec![Some(-0.5)]));
        // 0, -0 and the two that are not finite occur twice each; 0 comes first.
        let common = content.common.clone().unwrap();
        assert_eq!((common.value, common.share), (vec![Some(0.0)], 2.0 / 6.0));
        // 1 to 0, 1 to 0 below, 0 to -3 below, 0 to -3.
        assert_eq!(content.neighbours, Some(vec![Some(8.0 / 4.0)]));
        let grid = &content.grid.as_ref().unwrap()[0];
        assert_eq!(
            (grid[0], grid[5], grid[6], grid[15]),
            (Some(1.0), Some(1.0), Some(0.0), None)
        );
        assert_eq!((grid[128], grid[255]), (Some(0.0), None));
        content.check().unwrap();
        assert!(measure(Format::R32f, 3, 2, 16, &bytes[..27]).is_err());
        assert!(measure(Format::R32f, 0, 2, 16, &bytes).is_err());
    }

    #[test]
    fn the_cells_divide_the_columns() {
        for size in [16, 17, 100, 1920] {
            let all: Vec<usize> = (0..CELLS).flat_map(|i| cell(i, size)).collect();
            assert!(all.into_iter().eq(0..size));
        }
        assert_eq!((cell(0, 1), cell(15, 1)), (0..1, 0..1));
    }
}
