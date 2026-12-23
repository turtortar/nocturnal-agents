//! Black window for screen dimming. Each monitor gets its own process.

use eframe::egui;
use std::time::Instant;

pub fn run(monitor: usize) {
    let mut options = super::native_options();
    options.viewport = egui::ViewportBuilder::default().with_monitor(monitor).with_decorations(false).with_always_on_top().with_taskbar(false).with_app_id("nocturnal-agents");
    let _ = eframe::run_native("Nocturnal Agents", options, Box::new(|_| Ok(Box::new(Black { first: None, pointer: None }))));
}

struct Black {
    first: Option<Instant>,
    pointer: Option<egui::Pos2>,
}

impl eframe::App for Black {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] { [0.0, 0.0, 0.0, 1.0] }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        ui.painter().rect_filled(ui.max_rect(), 0.0, egui::Color32::BLACK);
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        self.first.get_or_insert_with(Instant::now);
    }

    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        let ready = self.first.is_some_and(|t| t.elapsed() > nocturnal_core::screen::SETTLE);
        for event in &raw.events {
            let input = match event {
                egui::Event::PointerMoved(p) => self.pointer.replace(*p).is_some_and(|old| old != *p),
                egui::Event::Key { .. } | egui::Event::PointerButton { .. } | egui::Event::MouseWheel { .. } => true,
                _ => false,
            };
            if ready && input { std::process::exit(0); }
        }
    }
}
