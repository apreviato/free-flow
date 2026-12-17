//! FreeFlow's icon, drawn at any size: the shapes of
//! clients/linux/packaging/freeflow.svg.

const BLUE: [u8; 3] = [0x1d, 0x4e, 0xd8];
/// While a task runs.
const ORANGE: [u8; 3] = [0xea, 0x58, 0x0c];
const ARROW: [(f32, f32); 6] = [
    (128.0, 52.0),
    (176.0, 140.0),
    (140.0, 132.0),
    (128.0, 204.0),
    (116.0, 132.0),
    (80.0, 140.0),
];

fn in_square(x: f32, y: f32) -> bool {
    const R: f32 = 56.0;
    let (dx, dy) = ((x - 128.0).abs() - (128.0 - R), (y - 128.0).abs() - (128.0 - R));
    dx.max(0.0).hypot(dy.max(0.0)) <= R
}

fn in_arrow(x: f32, y: f32) -> bool {
    let mut inside = false;
    let mut last = ARROW[ARROW.len() - 1];
    for corner in ARROW {
        let ((xi, yi), (xj, yj)) = (corner, last);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        last = corner;
    }
    inside
}

/// `size` x `size` RGBA pixels, not premultiplied.
pub fn rgba(size: u32, busy: bool) -> Vec<u8> {
    const SUB: u32 = 4; // samples per side of a pixel
    let back = if busy { ORANGE } else { BLUE };
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let (mut square, mut arrow) = (0u32, 0u32);
            for s in 0..SUB * SUB {
                let at = |p: u32, s: u32| (p as f32 + (s as f32 + 0.5) / SUB as f32) * 256.0 / size as f32;
                let (x, y) = (at(px, s % SUB), at(py, s / SUB));
                square += u32::from(in_square(x, y));
                arrow += u32::from(in_arrow(x, y));
            }
            let mix = |c: u8| match square {
                0 => c,
                n => ((u32::from(c) * (n - arrow) + 255 * arrow) / n) as u8,
            };
            out.extend([mix(back[0]), mix(back[1]), mix(back[2])]);
            out.push((square * 255 / (SUB * SUB)) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_are_clear_the_arrow_is_white_and_the_rest_is_blue() {
        let px = rgba(64, false);
        let at = |x: usize, y: usize| &px[(y * 64 + x) * 4..][..4];
        assert_eq!(at(0, 0)[3], 0);
        assert_eq!(at(32, 28), [255, 255, 255, 255]);
        assert_eq!(at(6, 32), [0x1d, 0x4e, 0xd8, 255]);
        assert_eq!(rgba(16, true)[(8 * 16 + 1) * 4..][..3], ORANGE);
    }
}
