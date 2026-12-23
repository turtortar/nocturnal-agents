//! On X11 the graphics driver reads the window's connection too, in a thread of its own, until the picture is on the screen.
//! A click or key that comes in that moment is already read when the window starts to wait: nothing wakes it, and the click
//! only counted with the next movement, or never. So after the last picture the window is woken twice to look again. It
//! draws nothing for that.

use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

pub struct Nudge(Sender<Duration>);

const AFTER: [Duration; 2] = [Duration::from_millis(20), Duration::from_millis(100)];

impl Nudge {
    pub fn new(ctx: &eframe::egui::Context) -> Nudge {
        let (tx, rx) = channel::<Duration>();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            while let Ok(first) = rx.recv() {
                let (mut next, mut done) = (first, 0);
                while let Some(after) = AFTER.get(done) {
                    match rx.recv_timeout(*after) {
                        Ok(newer) => (next, done) = (newer, 0),
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => {
                            // Only a wish for a picture sooner than the planned one reaches the window: one millisecond is enough.
                            let Some(left) = next.checked_sub(*after + Duration::from_millis(1)) else { break };
                            ctx.request_repaint_after(left);
                            (next, done) = (left, done + 1);
                        }
                    }
                }
            }
        });
        Nudge(tx)
    }

    /// A picture was drawn, and the next one is planned in `next`.
    pub fn drawn(&self, next: Duration) {
        let _ = self.0.send(next.min(Duration::from_secs(60)));
    }
}
