//! Faults of a helper who knew only the renderer, and not how frames are compared.

use super::pixels::{Image, hash};
use ugv_frames::Format;

/// What the faults are called, by their number.
pub const NAMES: [&str; 10] = [
    "one pixel to the right",
    "scissor too small",
    "seam between two triangles",
    "flat compression blocks",
    "gamma applied twice",
    "rounded down",
    "blending left on",
    "wrong row length",
    "clamped to 1",
    "half the resolution",
];

/// Changes what a pass has just drawn. `new` is the whole texture after the pass, `old` before it,
/// and `[left, top, width, height]` the part that the pass wrote.
pub fn unforeseen(number: usize, new: &mut Image, area: [usize; 4], old: &Image) {
    let fault = match number {
        0 => one_pixel_right,
        1 => small_scissor,
        2 => seam,
        3 => flat_blocks,
        4 => gamma_twice,
        5 => rounded_down,
        6 => blending_left_on,
        7 => wrong_row_length,
        8 => clamped,
        9 => half_resolution,
        _ => return,
    };
    let [left, top, width, height] = area;
    let part = |image: &Image| {
        Image::draw(image.format, width, height, |x, y| {
            image.at(left + x, top + y)
        })
    };
    let (right, old) = (part(new), part(old));
    for y in 0..height {
        for x in 0..width {
            new.put(left + x, top + y, fault(&right, &old, x, y));
        }
    }
}

// Each fault gets only the part that the pass wrote, as it should be and as it was before, and
// returns what is stored at x and y.

/// A pixel centre at the corner instead of the middle: all moves by one, the first column repeats.
fn one_pixel_right(right: &Image, _: &Image, x: usize, y: usize) -> [f32; 4] {
    right.at(x.saturating_sub(1), y)
}

/// The scissor of a smaller target is still set: an eighth at the right and the bottom stays old.
fn small_scissor(right: &Image, old: &Image, x: usize, y: usize) -> [f32; 4] {
    let inside = x < right.width - right.width / 8 && y < right.height - right.height / 8;
    if inside { right } else { old }.at(x, y)
}

/// Two triangles do not share their edge exactly: one old pixel per row, along the diagonal.
fn seam(right: &Image, old: &Image, x: usize, y: usize) -> [f32; 4] {
    let on_edge = right.width > 1 && x == y * right.width / right.height;
    if on_edge { old } else { right }.at(x, y)
}

/// The compression data is out of date: one in eight blocks of 8x8 shows only its first pixel.
fn flat_blocks(right: &Image, _: &Image, x: usize, y: usize) -> [f32; 4] {
    let (column, row) = (x / 8, y / 8);
    if hash(41, column as u64, row as u64).is_multiple_of(8) {
        right.at(column * 8, row * 8)
    } else {
        right.at(x, y)
    }
}

/// The shader and the format both encode for the screen (a square root here). Alpha stays.
fn gamma_twice(right: &Image, _: &Image, x: usize, y: usize) -> [f32; 4] {
    let [r, g, b, a] = right.at(x, y);
    let [r, g, b] = [r, g, b].map(|v| if v > 0.0 { v.sqrt() } else { v });
    [r, g, b, a]
}

/// Values are cut off instead of rounded: about half of the pixels are the least bit too dark.
fn rounded_down(right: &Image, _: &Image, x: usize, y: usize) -> [f32; 4] {
    let pixel = right.at(x, y);
    if hash(43, x as u64, y as u64).is_multiple_of(2) {
        return pixel;
    }
    match right.format {
        Format::R8 | Format::Rgba8 => pixel.map(|v| v - 1.0 / 255.0),
        _ => pixel.map(|v| v * (1.0 - 1.0 / 1024.0)),
    }
}

/// The blend state of an earlier draw is still set: a quarter of the old picture shines through.
fn blending_left_on(right: &Image, old: &Image, x: usize, y: usize) -> [f32; 4] {
    let (new, old) = (right.at(x, y), old.at(x, y));
    [0, 1, 2, 3].map(|i| new[i] * 0.75 + old[i] * 0.25)
}

/// A copy takes each row for one pixel longer than it is, so the picture leans to the side.
fn wrong_row_length(right: &Image, _: &Image, x: usize, y: usize) -> [f32; 4] {
    let at = (y * (right.width + 1) + x) % (right.width * right.height);
    right.at(at % right.width, at / right.width)
}

/// The picture went through a format that ends at 1: all that is brighter is lost.
fn clamped(right: &Image, _: &Image, x: usize, y: usize) -> [f32; 4] {
    right.at(x, y).map(|v| v.clamp(0.0, 1.0))
}

/// The second level of detail is shown instead of the first: 2x2 pixels share their average.
fn half_resolution(right: &Image, _: &Image, x: usize, y: usize) -> [f32; 4] {
    let (x, y) = (x - x % 2, y - y % 2);
    let (next, below) = ((x + 1).min(right.width - 1), (y + 1).min(right.height - 1));
    let four = [(x, y), (next, y), (x, below), (next, below)].map(|(x, y)| right.at(x, y));
    [0, 1, 2, 3].map(|i| (four[0][i] + four[1][i] + four[2][i] + four[3][i]) * 0.25)
}
