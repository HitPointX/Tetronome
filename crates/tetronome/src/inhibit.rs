//! Keep the display awake and the machine out of idle sleep while running.
//! An app built to run for hours must not be DPMS'd or suspended under
//! itself; when stopped, normal power management resumes.

#[cfg(target_os = "linux")]
use std::process::{Child, Command, Stdio};

use sdl3::sys;

#[derive(Default)]
pub struct Inhibitor {
    active: bool,
    #[cfg(target_os = "linux")]
    sleep: Option<Child>,
}

impl Inhibitor {
    pub fn set(&mut self, on: bool) {
        if on == self.active {
            return;
        }
        self.active = on;
        // SAFETY: plain SDL calls on the main thread. On Linux SDL uses the
        // Wayland idle-inhibit protocol or the D-Bus screensaver interface.
        unsafe {
            if on {
                sys::video::SDL_DisableScreenSaver();
            } else {
                sys::video::SDL_EnableScreenSaver();
            }
        }
        #[cfg(target_os = "linux")]
        if on {
            self.sleep = systemd_inhibit();
        } else if let Some(mut child) = self.sleep.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Inhibitor {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// Hold a logind idle inhibitor for as long as the child lives. Blocks idle
/// suspend only; a deliberate suspend still works.
#[cfg(target_os = "linux")]
fn systemd_inhibit() -> Option<Child> {
    Command::new("systemd-inhibit")
        .args(["--what=idle", "--who=Tetronome", "--why=Metronome running", "--mode=block", "sleep", "infinity"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}
