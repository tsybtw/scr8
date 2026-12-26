//! Raw screen capture. Returns uncompressed pixels as fast as the OS allows;
//! encoding happens elsewhere so the hotkey thread is never blocked.

#[cfg(windows)]
mod dda;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use crate::config::Region;

#[cfg(target_os = "macos")]
pub use macos::{capture, ensure_permission};
#[cfg(windows)]
pub use windows::{capture, capture_gdi, ensure_permission};

/// The whole main display, in capture coordinates.
#[cfg(feature = "selftest")]
pub fn primary_region() -> crate::config::Region {
    #[cfg(windows)]
    {
        windows::primary_region()
    }
    #[cfg(target_os = "macos")]
    {
        macos::primary_region()
    }
}

/// Which capture method is in use, for the self-test report.
#[cfg(feature = "selftest")]
pub fn backend_status() -> String {
    #[cfg(windows)]
    {
        dda::status()
    }
    #[cfg(target_os = "macos")]
    {
        macos::backend_status()
    }
}

/// Prepares the fastest capture method ahead of the first screenshot.
pub fn warm_up() {
    #[cfg(windows)]
    dda::warm_up();
}

/// 4 bytes per pixel in B, G, R, X order, rows tightly packed.
/// Areas not covered by any monitor are black.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgrx: Vec<u8>,
}

/// An already captured picture of `area`, to cut from.
pub struct Part<'a> {
    pub area: Region,
    pub width: u32,
    pub height: u32,
    pub bgrx: &'a [u8],
}

/// Cuts `sel` out of pictures of the monitors, as if it had been captured at
/// that moment. Like a live capture, it uses the sharpest pixel density among
/// the monitors it touches, and black where there is none.
pub fn cut(parts: &[Part], sel: Region) -> Frame {
    let end = |r: Region| (r.x as i64 + r.w as i64, r.y as i64 + r.h as i64);
    let (sel_r, sel_b) = end(sel);
    let hits: Vec<&Part> = parts
        .iter()
        .filter(|p| {
            let (r, b) = end(p.area);
            (p.area.x as i64) < sel_r
                && (p.area.y as i64) < sel_b
                && r > sel.x as i64
                && b > sel.y as i64
        })
        .collect();
    let density = |p: &Part| p.width as f64 / p.area.w.max(1) as f64;
    let scale = hits.iter().map(|p| density(p)).fold(1.0, f64::max);
    let width = ((sel.w as f64 * scale).round() as usize).max(1);
    let height = ((sel.h as f64 * scale).round() as usize).max(1);
    let mut bgrx = vec![0u8; width * height * 4];
    for p in hits {
        let k = density(p) / scale;
        // The source pixel for each output column and row, if this part has it.
        let map = |len: usize, sel_at: i32, at: i32, limit: u32| -> Vec<Option<usize>> {
            let shift = (sel_at as f64 - at as f64) * density(p);
            (0..len)
                .map(|i| {
                    let v = ((i as f64 + 0.5) * k + shift).floor();
                    (v >= 0.0 && v < limit as f64).then_some(v as usize)
                })
                .collect()
        };
        let cols = map(width, sel.x, p.area.x, p.width);
        let rows = map(height, sel.y, p.area.y, p.height);
        // Covered columns are one run; without scaling it copies directly.
        let Some(first) = cols.iter().position(|c| c.is_some()) else {
            continue;
        };
        let run = cols[first..].iter().map_while(|c| *c).collect::<Vec<_>>();
        for (y, src_y) in rows.iter().enumerate() {
            let Some(src_y) = src_y else { continue };
            let src = &p.bgrx[src_y * p.width as usize * 4..][..p.width as usize * 4];
            let dst = &mut bgrx[(y * width + first) * 4..][..run.len() * 4];
            if k == 1.0 {
                dst.copy_from_slice(&src[run[0] * 4..][..run.len() * 4]);
            } else {
                for (d, x) in dst.as_chunks_mut::<4>().0.iter_mut().zip(&run) {
                    d.copy_from_slice(&src[x * 4..][..4]);
                }
            }
        }
    }
    Frame {
        width: width as u32,
        height: height as u32,
        bgrx,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(x: i32, y: i32, w: u32, h: u32) -> Region {
        Region { x, y, w, h }
    }

    /// Pixels that encode their own position and a monitor number.
    fn picture(w: u32, h: u32, id: u8) -> Vec<u8> {
        (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| [x as u8, y as u8, id, 0]))
            .collect()
    }

    fn at(f: &Frame, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * f.width + x) * 4) as usize;
        [f.bgrx[i], f.bgrx[i + 1], f.bgrx[i + 2]]
    }

    #[test]
    fn cuts_across_monitors_and_leaves_gaps_black() {
        // The second monitor is to the left of the first and shorter.
        let (a, b) = (picture(100, 80, 1), picture(60, 40, 2));
        let parts = [
            Part {
                area: region(0, 0, 100, 80),
                width: 100,
                height: 80,
                bgrx: &a,
            },
            Part {
                area: region(-60, 0, 60, 40),
                width: 60,
                height: 40,
                bgrx: &b,
            },
        ];
        let f = cut(&parts, region(-10, 30, 30, 20));
        assert_eq!((f.width, f.height), (30, 20));
        assert_eq!(at(&f, 0, 0), [50, 30, 2]);
        assert_eq!(at(&f, 9, 9), [59, 39, 2]);
        assert_eq!(at(&f, 9, 10), [0, 0, 0]);
        assert_eq!(at(&f, 10, 0), [0, 30, 1]);
        assert_eq!(at(&f, 29, 19), [19, 49, 1]);
    }

    #[test]
    fn cuts_at_native_density_on_retina() {
        // 50 × 40 points shown with 100 × 80 pixels, next to a plain one.
        let (a, b) = (picture(100, 80, 1), picture(50, 40, 2));
        let parts = [
            Part {
                area: region(0, 0, 50, 40),
                width: 100,
                height: 80,
                bgrx: &a,
            },
            Part {
                area: region(50, 0, 50, 40),
                width: 50,
                height: 40,
                bgrx: &b,
            },
        ];
        let f = cut(&parts, region(10, 5, 20, 10));
        assert_eq!((f.width, f.height), (40, 20));
        assert_eq!(at(&f, 0, 0), [20, 10, 1]);
        assert_eq!(at(&f, 39, 19), [59, 29, 1]);
        // Spanning both: the plain one is doubled.
        let f = cut(&parts, region(45, 0, 10, 10));
        assert_eq!((f.width, f.height), (20, 20));
        assert_eq!(at(&f, 9, 0), [99, 0, 1]);
        assert_eq!(at(&f, 10, 0), [0, 0, 2]);
        assert_eq!(at(&f, 13, 3), [1, 1, 2]);
    }
}
