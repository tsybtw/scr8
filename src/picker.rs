//! Shows the area picker and waits for the result. Windows draws it in the
//! calling process with GDI; macOS runs it as a child process (`--select`).

use crate::capture::Frame;
use crate::config::Region;

pub fn pick_area(initial: Option<Region>) -> Option<Region> {
    #[cfg(windows)]
    {
        crate::overlay_win::pick(initial)
    }
    #[cfg(not(windows))]
    {
        let mut args = vec!["--select".to_owned()];
        args.extend(initial.map(Region::to_arg));
        Region::parse(String::from_utf8_lossy(&run_child(&args)?).trim())
    }
}

/// Freezes the screen and lets the user drag an area to capture. Returns the
/// picture as the screen was when it froze, or `None` if cancelled.
pub fn shoot_area() -> Option<Frame> {
    #[cfg(windows)]
    {
        crate::overlay_win::shoot()
    }
    #[cfg(not(windows))]
    {
        // "width,height" on the first line, then the raw pixels.
        let mut out = run_child(&["--shoot".to_owned()])?;
        let end = out.iter().position(|&b| b == b'\n')?;
        let (w, h) = std::str::from_utf8(&out[..end]).ok()?.split_once(',')?;
        let (width, height) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
        out.drain(..=end);
        (out.len() == width as usize * height as usize * 4).then_some(Frame {
            width,
            height,
            bgrx: out,
        })
    }
}

/// Runs the picker process; its output, or `None` if the user cancelled.
#[cfg(not(windows))]
fn run_child(args: &[String]) -> Option<Vec<u8>> {
    use std::process::{Command, Stdio};
    let child = Command::new(std::env::current_exe().ok()?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    #[cfg(feature = "selftest")]
    {
        *CHILD.lock().unwrap() = Some(child.id());
    }
    let out = child.wait_with_output().ok();
    #[cfg(feature = "selftest")]
    {
        *CHILD.lock().unwrap() = None;
    }
    out.filter(|o| o.status.success()).map(|o| o.stdout)
}

#[cfg(all(not(windows), feature = "selftest"))]
static CHILD: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);

/// Closes an open picker as if Esc was pressed (used by the self-test).
#[cfg(feature = "selftest")]
pub fn cancel() {
    #[cfg(windows)]
    crate::overlay_win::cancel();
    #[cfg(not(windows))]
    if let Some(pid) = *CHILD.lock().unwrap() {
        let _ = std::process::Command::new("kill")
            .arg(pid.to_string())
            .status();
    }
}
