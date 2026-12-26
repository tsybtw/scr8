use std::time::Instant;

use crate::capture;
use crate::config::{Encoding, PngLevel, Region};
use crate::encode::encode;

pub struct Row {
    pub encoding: Encoding,
    pub encode_ms: f64,
    pub write_ms: f64,
    pub bytes: usize,
}

pub struct Report {
    pub width: u32,
    pub height: u32,
    pub capture_ms: f64,
    pub rows: Vec<Row>,
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// Times every PNG level, and JPG at the given quality.
pub fn run(region: Region, jpg_quality: u8) -> Result<Report, String> {
    // Warm-up, then median of several runs.
    let mut frame = capture::capture(region)?;
    let mut times = Vec::new();
    for _ in 0..7 {
        let t = Instant::now();
        frame = capture::capture(region)?;
        times.push(ms(t));
    }
    let capture_ms = median(times);

    let tmp = std::env::temp_dir().join(format!("scr8-bench-{}.tmp", std::process::id()));
    let mut rows = Vec::new();
    let encodings = PngLevel::ALL
        .map(Encoding::Png)
        .into_iter()
        .chain([Encoding::Jpg(jpg_quality)]);
    for encoding in encodings {
        let mut enc = Vec::new();
        let mut wr = Vec::new();
        let mut bytes = 0;
        for _ in 0..3 {
            let t = Instant::now();
            let data = encode(&frame, encoding)?;
            enc.push(ms(t));
            bytes = data.len();
            let t = Instant::now();
            std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
            wr.push(ms(t));
        }
        rows.push(Row {
            encoding,
            encode_ms: median(enc),
            write_ms: median(wr),
            bytes,
        });
    }
    let _ = std::fs::remove_file(&tmp);
    Ok(Report {
        width: frame.width,
        height: frame.height,
        capture_ms,
        rows,
    })
}
