//! A deck as a flower bed: a plant for each card, taller the longer it is known.

use gam::menu::{PixelColor, Point};
use precursor_appkit::screen::Screen;

/// Not seen, missed, then the waits of 1, 3, 7, 16 and 35 days. Drawn from the ground up.
const PLANTS: [&[&str]; 7] = [
    &["......##......", "....######...."],
    &[".....#..#.....", "......##......", "......#.......", "......#......."],
    &["...##....##...", "..####..####..", "....##.###....", "......##......", "......#.......", "......#.......", "......#.......", "......#......."],
    &[
        "......##......", ".....####.....", "......##......", "......#.......", ".###..#..###..", "..###.#.###...", "....###.......",
        "......#.......", ".###..#..###..", "..###.#.###...", "....####......", "......#.......", "......#.......",
    ],
    &[
        "......##......", ".....####.....", "....######....", "....##.###....", "....######....", ".....####.....", "......##......",
        "......#.......", ".###..#..###..", "..###.#.###...", "....####......", "......#.......", "......#.......", ".###..#..###..",
        "..###.#.###...", "....####......", "......#.......", "......#.......",
    ],
    &[
        "...#..##..#...", "...##.##.##...", "...########...", "...##.##.##...", "...########...", "....######....", ".....####.....",
        "......##......", "......#.......", "......#.......", ".###..#..###..", ".####.#.####..", "..####.###....", "....####......",
        "......#.......", "......#.......", ".###..#..###..", ".####.#.####..", "..####.###....", "....####......", "......#.......",
        "......#.......", "......#.......",
    ],
    &[
        "....##..##....", "...####.###...", ".#.###..###.#.", ".###..##..###.", "####.####.####", ".##.######.##.", "...###..###...",
        ".##.######.##.", "####.####.####", ".###..##..###.", ".#.###..###.#.", "...###.####...", "....##..##....", "......#.......",
        "......#.......", ".###..#..###..", ".####.#.####..", "..####.###....", "....####......", "......#.......", "......#.......",
        ".###..#..###..", ".####.#.####..", "..####.###....", "....####......", "......#.......", "......#.......", "......#.......",
    ],
];
const TALLEST: isize = 28;

/// Draw the bed between `top` and `bottom`, a plant for each level. A deck with
/// more cards than there is room for has several cards to a plant; returns how many.
pub fn draw(s: &Screen, top: isize, bottom: isize, levels: &[u8]) -> usize {
    let (left, width) = (8, s.size().x - 16);
    let size = |k: isize| (width / (15 * k + 5), (bottom - top) / (TALLEST * k + 6));
    // Small decks get big plants.
    let fits = |k: &isize| size(*k).0 * size(*k).1 >= levels.len() as isize;
    let k = [4, 3, 2].into_iter().find(fits).unwrap_or(1);
    let (across, rows) = size(k);
    let room = (across * rows).max(1) as usize;
    let each = levels.len().div_ceil(room).max(1);
    let plants: Vec<u8> = levels
        .chunks(each)
        .map(|c| ((c.iter().map(|l| *l as usize).sum::<usize>() + c.len() / 2) / c.len()) as u8)
        .collect();
    let step = width / across.max(1);
    let row_h = TALLEST * k + 6;
    // The last row stands at the bottom.
    let used = plants.len().div_ceil(across as usize) as isize;
    let mut rects = Vec::new();
    for (i, level) in plants.iter().enumerate() {
        let (row, col) = (i as isize / across, i as isize % across);
        let ground = bottom - 3 - (used - 1 - row) * row_h;
        let picture = PLANTS[(*level as usize).min(PLANTS.len() - 1)];
        // A short row stands in the middle.
        let here = (plants.len() as isize - row * across).min(across);
        let x0 = left + (width - here * step) / 2 + col * step + (step - 14 * k) / 2;
        for (j, line) in picture.iter().enumerate() {
            let y = ground - (picture.len() - j) as isize * k;
            let mut from = None;
            for (x, c) in line.bytes().chain([b'.']).enumerate() {
                match (c, from) {
                    (b'#', None) => from = Some(x),
                    (b'.', Some(a)) => {
                        rects.push((Point::new(x0 + a as isize * k, y), Point::new(x0 + x as isize * k - 1, y + k - 1)));
                        from = None;
                    }
                    _ => {}
                }
            }
        }
    }
    for row in 0..used {
        let ground = bottom - 3 - row * row_h;
        rects.push((Point::new(left, ground), Point::new(left + width - 1, ground)));
    }
    s.fill_rects(rects, PixelColor::Dark);
    each
}
