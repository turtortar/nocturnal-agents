//! Work on a thread of its own, so the window never stands still for it.

use eframe::egui;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// One piece of work at a time and its result, once it is there.
pub struct Later<T>(Option<Receiver<T>>);

impl<T> Default for Later<T> {
    fn default() -> Self {
        Later(None)
    }
}

impl<T: Send + 'static> Later<T> {
    pub fn busy(&self) -> bool {
        self.0.is_some()
    }

    /// Nothing happens while earlier work still goes on. The window is drawn again when this is done.
    pub fn start(&mut self, ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static) {
        self.run(ctx, work, |_| true);
    }

    /// For a look that mostly finds what is `shown` already: only something new is drawn at once, for each
    /// request draws two pictures. The next picture takes the result in either way.
    pub fn start_quiet(&mut self, ctx: &egui::Context, shown: T, work: impl FnOnce() -> T + Send + 'static)
    where
        T: PartialEq,
    {
        self.run(ctx, work, move |found| *found != shown);
    }

    fn run(&mut self, ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static, news: impl FnOnce(&T) -> bool + Send + 'static) {
        if self.busy() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let found = work();
            let draw = news(&found);
            let _ = tx.send(found);
            if draw {
                ctx.request_repaint();
            }
        });
        self.0 = Some(rx);
    }

    /// The result, once.
    pub fn take(&mut self) -> Option<T> {
        let r = self.0.as_ref()?.try_recv();
        if !matches!(r, Err(TryRecvError::Empty)) {
            self.0 = None; // also when the work failed: the next one may start
        }
        r.ok()
    }
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;

    fn wait<T: Send + 'static>(l: &mut Later<T>) -> Option<T> {
        while l.busy() {
            if let Some(r) = l.take() {
                return Some(r);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        None
    }

    #[test]
    fn one_result_and_free_again_even_after_a_failure() {
        let ctx = egui::Context::default();
        let mut l = Later::default();
        assert_eq!(l.take(), None);
        let (go, gate) = channel::<()>();
        l.start(&ctx, move || {
            let _ = gate.recv();
            1
        });
        l.start(&ctx, || 2); // the first still works
        assert_eq!((l.take(), l.busy()), (None, true));
        drop(go);
        assert_eq!((wait(&mut l), l.busy()), (Some(1), false));
        l.start(&ctx, || panic!("on purpose"));
        assert_eq!((wait(&mut l), l.busy()), (None, false));
    }

    #[test]
    fn a_quiet_look_draws_only_what_is_new() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::time::{Duration, Instant};
        let ctx = egui::Context::default();
        let asked = std::sync::Arc::new(AtomicU32::new(0));
        let count = asked.clone();
        ctx.set_request_repaint_callback(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
        });
        let mut l = Later::default();
        l.start_quiet(&ctx, 1, || 1);
        assert_eq!(wait(&mut l), Some(1), "the result comes in any case");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(asked.load(Ordering::SeqCst), 0, "nothing new: no picture for it");
        l.start_quiet(&ctx, 1, || 2);
        assert_eq!(wait(&mut l), Some(2));
        let began = Instant::now();
        while asked.load(Ordering::SeqCst) == 0 {
            assert!(began.elapsed() < Duration::from_secs(10), "something new is drawn at once");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
