//! Faults of a helper who knew only the renderer, and not how frames are compared.

use super::pixels::Image;

/// What the faults are called, by their number.
pub const NAMES: [&str; 0] = [];

/// Changes what a pass has just drawn. `new` is the whole texture after the pass, `old` before it,
/// and `[left, top, width, height]` the part that the pass wrote.
pub fn unforeseen(_number: usize, _new: &mut Image, _area: [usize; 4], _old: &Image) {}
