//! Pressing the mouse wheel scrolls towards the pointer, as in a browser. Works on the raw input, so
//! every page has it. The wheel itself scrolls in plain steps: nothing is eased.

use crate::style;
use eframe::egui::{self, Event, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput, vec2};

/// Around the pressed wheel nothing scrolls yet, points.
const DEAD: f32 = 12.0;
/// egui smooths larger steps once more.
const PART: f32 = 7.9;

/// The wheel was pressed: scrolling goes on by itself.
struct Pressed {
    at: Pos2,
    now: Pos2,
    /// Moved away: then letting go of the wheel ends it. Pressed and let go at once, it stays on.
    moved: bool,
}

#[derive(Default)]
pub struct Glide {
    time: f64,
    pressed: Option<Pressed>,
    /// This button ended the scrolling: letting go of it is no click either.
    eat: Option<PointerButton>,
}

impl Glide {
    /// It scrolls: the next frame should come at once.
    pub fn active(&self) -> bool {
        self.pressed.is_some()
    }

    /// Call with the input of every frame.
    pub fn input(&mut self, raw: &mut RawInput) {
        let was = self.pressed.is_some();
        let mut last = self.pressed.as_ref().map(|p| p.now);
        raw.events.retain(|e| match e {
            // egui's pointer stays where the wheel was pressed, so that page goes on scrolling.
            Event::PointerMoved(to) => match &mut self.pressed {
                Some(p) => {
                    (p.now, last) = (*to, Some(*to));
                    p.moved |= (*to - p.at).length() > DEAD;
                    false
                }
                None => true,
            },
            Event::PointerGone => self.pressed.is_none(),
            Event::PointerButton { button, pressed: false, .. } if self.eat == Some(*button) => {
                self.eat = None;
                false
            }
            Event::PointerButton { button: PointerButton::Middle, pressed: false, .. } => {
                if self.pressed.as_ref().is_some_and(|p| p.moved) {
                    self.pressed = None;
                }
                false
            }
            Event::PointerButton { button, pressed: true, .. } if self.pressed.take().is_some() => {
                self.eat = Some(*button);
                false
            }
            Event::PointerButton { button: PointerButton::Middle, pos, .. } => {
                self.pressed = Some(Pressed { at: *pos, now: *pos, moved: false });
                false
            }
            Event::MouseWheel { .. } => {
                self.pressed = None;
                true
            }
            Event::Key { key: egui::Key::Escape, pressed: true, .. } => self.pressed.take().is_none(),
            _ => true,
        });
        if !raw.focused {
            self.pressed = None;
        }
        if was && self.pressed.is_none() {
            raw.events.extend(last.map(Event::PointerMoved)); // where the pointer really is
        }

        let now = raw.time.unwrap_or(self.time);
        let dt = ((now - self.time) as f32).clamp(0.0, 0.03);
        self.time = now;
        let mut by = 0.0;
        if let Some(p) = &self.pressed {
            let off = p.now.y - p.at.y;
            let far = (off.abs() - DEAD).max(0.0);
            by -= off.signum() * (6.0 * far + far * far / 100.0) * dt;
        }
        while by != 0.0 {
            let part = by.clamp(-PART, PART);
            by -= part;
            raw.events.push(Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(0.0, part), phase: egui::TouchPhase::Move, source: MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE });
        }
    }

    /// The sign where the wheel was pressed. Call it last.
    pub fn paint(&self, ctx: &egui::Context) {
        let Some(p) = &self.pressed else { return };
        ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
        let d = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("wheel pressed")));
        d.circle(p.at, 14.0, style::card(), egui::Stroke::new(1.0, style::faint()));
        d.circle_filled(p.at, 2.0, style::ink());
        for way in [-1.0, 1.0] {
            let tip = [(-4.0, 6.0), (4.0, 6.0), (0.0, 10.5)].map(|(x, y)| p.at + vec2(x, way * y)).to_vec();
            d.add(egui::Shape::convex_polygon(tip, style::ink(), egui::Stroke::NONE));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    /// One frame of 1/144 s. Returns how far it scrolls.
    fn frame(g: &mut Glide, events: Vec<Event>) -> (f32, Vec<Event>) {
        let mut raw = RawInput { time: Some(g.time + 1.0 / 144.0), events, focused: true, ..RawInput::default() };
        g.input(&mut raw);
        let mut by = 0.0;
        raw.events.retain(|e| match e {
            Event::MouseWheel { unit: MouseWheelUnit::Point, delta, .. } => {
                assert!(delta.y.abs() < 8.0, "egui would smooth it again");
                by += delta.y;
                false
            }
            _ => true,
        });
        (by, raw.events)
    }

    fn button(button: PointerButton, pressed: bool, y: f32) -> Event {
        Event::PointerButton { pos: pos2(50.0, y), button, pressed, modifiers: egui::Modifiers::NONE }
    }

    #[test]
    fn the_pressed_wheel_scrolls_towards_the_pointer_until_a_click() {
        let mut g = Glide::default();
        let (by, rest) = frame(&mut g, vec![button(PointerButton::Middle, true, 100.0), button(PointerButton::Middle, false, 100.0)]);
        assert!(by == 0.0 && rest.is_empty() && g.active(), "pressed and let go: it stays on");
        let (slow, rest) = frame(&mut g, vec![Event::PointerMoved(pos2(50.0, 150.0))]);
        assert!(slow < 0.0 && rest.is_empty(), "down the page; egui's pointer stays");
        assert!(frame(&mut g, vec![Event::PointerMoved(pos2(50.0, 300.0))]).0 < 2.0 * slow, "farther away is faster");
        assert!(frame(&mut g, vec![Event::PointerMoved(pos2(50.0, 40.0))]).0 > 0.0);
        let (_, rest) = frame(&mut g, vec![button(PointerButton::Primary, true, 40.0)]);
        assert_eq!(rest, [Event::PointerMoved(pos2(50.0, 40.0))], "the click only ends it");
        assert!(frame(&mut g, vec![button(PointerButton::Primary, false, 40.0)]).1.is_empty() && !g.active());
        assert_eq!(frame(&mut g, vec![button(PointerButton::Primary, true, 40.0)]).1.len(), 1, "the next click is a click");
    }

    #[test]
    fn held_and_moved_it_ends_when_the_wheel_is_let_go() {
        let mut g = Glide::default();
        frame(&mut g, vec![button(PointerButton::Middle, true, 100.0)]);
        assert!(frame(&mut g, vec![Event::PointerMoved(pos2(50.0, 200.0))]).0 < 0.0);
        frame(&mut g, vec![button(PointerButton::Middle, false, 200.0)]);
        assert!(!g.active());
    }
}
