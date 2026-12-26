//! Hotkey → capture → save pipeline.
//!
//! One dedicated thread does nothing but grab raw pixels, so a burst of key
//! presses is never lost; encoding and disk writes run on a worker pool.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};

use crate::capture::{self, Frame};
use crate::config::{Encoding, Region};
use crate::encode::encode;

#[derive(Clone)]
pub struct Target {
    pub name: String,
    pub region: Region,
    pub folder: PathBuf,
}

struct Job {
    frame: Frame,
    path: PathBuf,
    encoding: Encoding,
}

#[derive(Clone)]
pub struct Engine {
    /// Hotkey id → what to capture. Swapped wholesale when binds change.
    pub targets: Arc<RwLock<HashMap<u32, Target>>>,
    encoding: Arc<RwLock<Encoding>>,
    names: Arc<Mutex<NameGen>>,
    jobs: Sender<Job>,
    pub saved: Arc<AtomicU64>,
    pub last_error: Arc<Mutex<Option<String>>>,
    /// Bumped on every failure so the UI can tell new errors from old ones.
    pub errors: Arc<AtomicU64>,
    /// Wakes the UI thread (even while its window is hidden).
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Engine {
    pub fn start(
        encoding: Encoding,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> (Self, Sender<GlobalHotKeyEvent>) {
        let (job_tx, job_rx) = unbounded::<Job>();
        let engine = Self {
            targets: Arc::default(),
            encoding: Arc::new(RwLock::new(encoding)),
            names: Arc::default(),
            jobs: job_tx,
            saved: Arc::default(),
            last_error: Arc::default(),
            errors: Arc::default(),
            wake: Arc::new(wake),
        };
        let workers = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8);
        for i in 0..workers {
            let rx = job_rx.clone();
            let e = engine.clone();
            thread::Builder::new()
                .name(format!("scr8-encode-{i}"))
                .spawn(move || e.encode_loop(rx))
                .expect("spawn encoder");
        }

        let (key_tx, key_rx) = unbounded::<GlobalHotKeyEvent>();
        let e = engine.clone();
        thread::Builder::new()
            .name("scr8-capture".into())
            .spawn(move || e.capture_loop(key_rx))
            .expect("spawn capture");
        (engine, key_tx)
    }

    pub fn set_encoding(&self, encoding: Encoding) {
        *self.encoding.write().unwrap() = encoding;
    }

    /// Queues a captured picture for encoding and saving.
    pub fn store(&self, frame: Frame, folder: &Path, name: &str) {
        let encoding = *self.encoding.read().unwrap();
        let path = self
            .names
            .lock()
            .unwrap()
            .next(folder, name, encoding.extension());
        let _ = self.jobs.send(Job {
            frame,
            path,
            encoding,
        });
    }

    fn capture_loop(&self, keys: Receiver<GlobalHotKeyEvent>) {
        capture::warm_up();
        // Windows registers hotkeys with MOD_NOREPEAT, so holding a combo
        // already yields a single event. macOS needs explicit tracking.
        #[cfg(target_os = "macos")]
        let mut held = std::collections::HashSet::new();
        for ev in keys {
            #[cfg(target_os = "macos")]
            {
                if ev.state == HotKeyState::Released {
                    held.remove(&ev.id);
                    continue;
                }
                if !held.insert(ev.id) {
                    continue;
                }
            }
            if ev.state != HotKeyState::Pressed {
                continue;
            }
            let Some(target) = self.targets.read().unwrap().get(&ev.id).cloned() else {
                continue;
            };
            match capture::capture(target.region) {
                Ok(frame) => self.store(frame, &target.folder, &target.name),
                Err(e) => self.report(e),
            }
        }
    }

    fn encode_loop(&self, jobs: Receiver<Job>) {
        for job in jobs {
            let result = encode(&job.frame, job.encoding).and_then(|data| {
                write_file(&job.path, &data).map_err(|e| {
                    let dir = job.path.parent().unwrap_or(&job.path);
                    format!("Can't save to {}: {e}", dir.display())
                })
            });
            match result {
                Ok(()) => {
                    self.saved.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => self.report(e),
            }
        }
    }

    fn report(&self, e: String) {
        *self.last_error.lock().unwrap() = Some(e);
        self.errors.fetch_add(1, Ordering::Relaxed);
        (self.wake)();
    }
}

fn write_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    match std::fs::write(path, data) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, data)
        }
        r => r,
    }
}

/// Unique, sortable file names even for many shots within one millisecond.
#[derive(Default)]
struct NameGen {
    last: String,
    seq: u32,
}

impl NameGen {
    fn next(&mut self, folder: &Path, bind: &str, ext: &str) -> PathBuf {
        let stamp = chrono::Local::now()
            .format("%Y-%m-%d_%H-%M-%S-%3f")
            .to_string();
        if stamp == self.last {
            self.seq += 1;
        } else {
            self.last = stamp.clone();
            self.seq = 0;
        }
        let prefix = sanitize(bind);
        let name = if self.seq == 0 {
            format!("{prefix}_{stamp}.{ext}")
        } else {
            format!("{prefix}_{stamp}_{}.{ext}", self.seq)
        };
        folder.join(name)
    }
}

fn sanitize(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let s = s.trim().trim_end_matches('.').to_owned();
    if s.is_empty() { "shot".into() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_within_a_millisecond() {
        let mut g = NameGen::default();
        let dir = Path::new("x");
        let names: std::collections::HashSet<_> =
            (0..1000).map(|_| g.next(dir, "a:b", "jpg")).collect();
        assert_eq!(names.len(), 1000);
        assert!(names.iter().all(|p| p.to_string_lossy().contains("a_b_")));
        assert!(names.iter().all(|p| p.extension().unwrap() == "jpg"));
    }

    /// Needs a real screen (and Screen Recording permission on macOS):
    /// `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_primary_area() {
        let r = Region {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let rep = crate::bench::run(r, 90).expect("bench");
        println!(
            "capture {:.2} ms for {}x{}",
            rep.capture_ms, rep.width, rep.height
        );
        #[cfg(windows)]
        {
            let _ = capture::capture_gdi(r);
            let t = std::time::Instant::now();
            for _ in 0..7 {
                capture::capture_gdi(r).expect("gdi");
            }
            println!(
                "gdi capture {:.2} ms",
                t.elapsed().as_secs_f64() * 1000.0 / 7.0
            );
        }
        for row in rep.rows {
            println!(
                "{:?}: encode {:.1} ms, write {:.1} ms, {} KB",
                row.encoding,
                row.encode_ms,
                row.write_ms,
                row.bytes / 1024
            );
        }
    }
}
