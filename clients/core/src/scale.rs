//! Shrinking a screenshot to the size the model reads.

/// The long edge of a frame unless the brain asks for another: what the macOS
/// app and the brain's own capture send. A model's time to read a picture
/// grows with its pixels, so a local model pays for every extra one.
pub const DEFAULT_MAX_EDGE: u32 = 1280;
/// What a brain may ask for: text is unreadable below, and the brain refuses
/// frames over 16 MP.
pub const MAX_EDGE_RANGE: (u32, u32) = (256, 3840);

/// The source pixels each output pixel covers, with the share of each one.
fn spans(from: u32, to: u32) -> Vec<(usize, Vec<f32>)> {
    let step = from as f64 / to as f64;
    (0..to)
        .map(|i| {
            let (a, b) = (i as f64 * step, ((i + 1) as f64 * step).min(from as f64));
            let (first, last) = (a as usize, (b.ceil() as usize).min(from as usize));
            let share = |p: usize| ((b.min(p as f64 + 1.0) - a.max(p as f64)) / (b - a)) as f32;
            (first, (first..last).map(share).collect())
        })
        .collect()
}

/// `data` (rows of `channels` bytes per pixel) with its long edge at most
/// `max_edge`, every source pixel weighted by the area it covers, so small
/// text stays legible at any ratio. None: it fits already.
pub fn shrink(data: &[u8], width: u32, height: u32, channels: usize, max_edge: u32) -> Option<(Vec<u8>, u32, u32)> {
    let long = width.max(height);
    if long <= max_edge || max_edge == 0 {
        return None;
    }
    let fit = |v: u32| ((v as u64 * max_edge as u64 + long as u64 / 2) / long as u64).max(1) as u32;
    let (w, h) = (fit(width), fit(height));
    let (xs, ys) = (spans(width, w), spans(height, h));
    let (src_row, row) = (width as usize * channels, w as usize * channels);
    let mut narrow = vec![0f32; row * height as usize];
    for (src, out) in data.chunks_exact(src_row).zip(narrow.chunks_exact_mut(row)) {
        for ((first, shares), px) in xs.iter().zip(out.chunks_exact_mut(channels)) {
            for (share, from) in shares.iter().zip(src[first * channels..].chunks_exact(channels)) {
                for (sum, v) in px.iter_mut().zip(from) {
                    *sum += share * *v as f32;
                }
            }
        }
    }
    let mut out = Vec::with_capacity(row * h as usize);
    let mut sums = vec![0f32; row];
    for (first, shares) in &ys {
        sums.fill(0.0);
        for (share, from) in shares.iter().zip(narrow[first * row..].chunks_exact(row)) {
            for (sum, v) in sums.iter_mut().zip(from) {
                *sum += share * v;
            }
        }
        out.extend(sums.iter().map(|v| v.round().clamp(0.0, 255.0) as u8));
    }
    Some((out, w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_aspect_and_leaves_small_frames_alone() {
        let px = vec![7u8; 1920 * 1080 * 3];
        let (out, w, h) = shrink(&px, 1920, 1080, 3, 768).unwrap();
        assert_eq!((w, h, out.len()), (768, 432, 768 * 432 * 3));
        assert!(out.iter().all(|v| *v == 7), "a plain area stays plain");
        let (_, w, h) = shrink(&px, 1080, 1920, 3, 1280).unwrap();
        assert_eq!((w, h), (720, 1280), "the long edge counts, on an upright monitor too");
        assert_eq!(shrink(&px, 1920, 1080, 3, 1920), None);
    }

    #[test]
    fn weighs_pixels_by_the_area_they_cover() {
        // 5 -> 2: each output covers 2.5 source pixels, the middle one is shared.
        let (out, w, h) = shrink(&[0, 0, 100, 200, 200], 5, 1, 1, 2).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(out, [20, 180]);
    }
}
