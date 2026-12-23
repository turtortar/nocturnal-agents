//! The night sky on the Home page, drawn from the logo's own parts. Nothing in it is decoration:
//! the moon is lit while the PC is kept awake, and every crab or star is a running agent.

use crate::mascot::{self, Look, Pose};
use crate::theme;
use crate::style::{bright, faint};
use eframe::egui::{self, Color32, Mesh, Painter, Pos2, Rect, Shape, pos2, vec2};
use nocturnal_core::agents::AgentKind;
use std::f32::consts::TAU;

fn sky_top() -> Color32 {
    theme::part(9)
}
fn dusk() -> Color32 {
    theme::part(10)
}

pub fn color(kind: AgentKind) -> Color32 {
    match kind {
        AgentKind::ClaudeCode => theme::part(12),
        AgentKind::Antigravity => theme::part(13),
        AgentKind::Colab => theme::part(14),
        AgentKind::Codex => theme::part(15),
        AgentKind::OpenCode => theme::part(16),
        AgentKind::Other(_) => theme::part(20),
    }
}

/// Night above, dusk at the horizon.
pub fn background(p: &Painter, r: Rect) {
    let mut m = Mesh::default();
    for (pos, c) in [(r.left_top(), sky_top()), (r.right_top(), sky_top()), (r.left_bottom(), dusk()), (r.right_bottom(), dusk())] {
        m.colored_vertex(pos, c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 2, 3);
    p.add(Shape::mesh(m));
}

/// Faint stars behind everything, each a little brighter or dimmer. They stand still.
pub fn stars(p: &Painter, r: Rect) {
    if theme::now_light() {
        return; // no stars by day
    }
    for i in 0..80u32 {
        // Fixed, scattered places: multiples of two irrational numbers never line up.
        let (x, y) = ((i as f32 * 0.618_034 + 0.13).fract(), (i as f32 * 0.754_878 + 0.31).fract());
        if (0.03..0.62).contains(&x) && (0.1..0.68).contains(&y) {
            continue; // the headline stands here
        }
        let pos = pos2(r.left() + x * r.width(), r.top() + y * r.height() * 0.8);
        let light = 0.30 + 0.22 * (i as f32).sin();
        p.circle_filled(pos, if i % 5 == 0 { 1.5 } else { 1.0 }, theme::part(19).gamma_multiply(light));
    }
}

fn glow(p: &Painter, c: Pos2, r: f32, color: Color32) {
    let mut m = Mesh::default();
    m.colored_vertex(c, color);
    for i in 0..=48u32 {
        m.colored_vertex(c + r * egui::Vec2::angled(TAU * i as f32 / 48.0), Color32::TRANSPARENT);
        if i > 0 {
            m.add_triangle(0, i, i + 1);
        }
    }
    p.add(Shape::mesh(m));
}

/// The logo's crescent, open to the upper right. `lit` 0 = dark moon, 1 = full light.
///
/// In a light theme it is as pale as the moon by day, and turns clear white when lit.
pub fn moon(p: &Painter, c: Pos2, r: f32, lit: f32) {
    let day = theme::now_light();
    // A circle with a smaller one cut out; both outlines run between the same two horns.
    const CUT: f32 = 0.80;
    const SHIFT: f32 = 0.40;
    const AXIS: f32 = -0.62; // radians: where the opening points
    const STEPS: u32 = 72;
    let horn = ((SHIFT * SHIFT + 1.0 - CUT * CUT) / (2.0 * SHIFT)).clamp(-1.0, 1.0).acos();
    let horn_cut = horn.sin().atan2(horn.cos() - SHIFT);
    let inner_c = c + r * SHIFT * egui::Vec2::angled(AXIS);
    let light = theme::part(11);
    glow(p, c, r * 2.3, light.gamma_multiply(if day { 0.55 } else { 0.16 } * lit));

    // Bands from the outer edge to the inner one: (position, colour lit, colour dark).
    let sky = sky_top().lerp_to_gamma(dusk(), 0.5);
    let on = |t: f32| sky.lerp_to_gamma(light, t);
    let off = |t: f32| sky.lerp_to_gamma(if day { Color32::WHITE } else { faint() }, t);
    // By day the crescent is a soft shape in the sky: its shaded side is a touch darker than the sky.
    let shade = |t: f32| sky.lerp_to_gamma(Color32::from_rgb(0x8F, 0xA9, 0xCC), t);
    let bands = if day {
        [(0.0, on(0.75), off(0.42)), (0.10, shade(0.42), shade(0.16)), (0.58, shade(0.30), shade(0.10)), (0.64, on(0.88), off(0.42)), (1.0, on(1.0), off(0.62))]
    } else { [
        (0.0, on(0.48), off(0.34)),
        (0.10, on(0.20), off(0.20)),
        (0.58, on(0.13), off(0.15)),
        (0.64, on(0.78), off(0.30)),
        (1.0, light.lerp_to_gamma(Color32::WHITE, 0.25), off(0.42)),
    ] };
    let mut m = Mesh::default();
    let cols = bands.len() as u32 + 2; // plus one see-through band on each side: smooth edges
    for i in 0..=STEPS {
        let t = i as f32 / STEPS as f32;
        let out_dir = egui::Vec2::angled(AXIS + egui::lerp(horn..=TAU - horn, t));
        let in_dir = egui::Vec2::angled(AXIS + egui::lerp(horn_cut..=TAU - horn_cut, t));
        let (a, b) = (c + r * out_dir, inner_c + r * CUT * in_dir);
        m.colored_vertex(a + out_dir * 1.2, Color32::TRANSPARENT);
        for (s, on, off) in bands {
            m.colored_vertex(a + (b - a) * s, off.lerp_to_gamma(on, lit));
        }
        m.colored_vertex(b - in_dir * 1.2, Color32::TRANSPARENT);
        if i > 0 {
            for k in 0..cols - 1 {
                let (n, l) = (i * cols + k, (i - 1) * cols + k);
                m.add_triangle(l, l + 1, n);
                m.add_triangle(l + 1, n, n + 1);
            }
        }
    }
    p.add(Shape::mesh(m));
}

/// An agent on the horizon.
#[derive(Clone)]
pub struct Standing {
    /// `AgentRow::key`
    pub key: String,
    pub kind: AgentKind,
    pub name: String,
    pub model: Option<String>,
    pub look: Look,
}

/// Agents side by side with their folder below, and "+N more" for those without room. Returns the
/// key of the one that was clicked ("" = the "more" tile).
pub fn lineup(ui: &mut egui::Ui, agents: &[Standing], more: usize) -> Option<String> {
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for Standing { key, kind, name, model, look } in agents {
            let (r, resp) = ui.allocate_exact_size(vec2(116.0, 62.0), egui::Sense::click());
            let p = ui.painter();
            if resp.hovered() || resp.has_focus() {
                p.rect_filled(r, 8.0, Color32::from_white_alpha(10));
            }
            mascot::agent(p, pos2(r.center().x, r.top() + 36.0), if *kind == AgentKind::ClaudeCode { 21.0 } else { 28.0 }, *kind, *look, dusk());
            let font = egui::FontId::proportional(12.5);
            let mut job = egui::text::LayoutJob::simple_singleline(name.clone(), font, if look.busy { bright() } else { faint() });
            job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 10.0);
            let g = p.layout_job(job);
            p.galley(pos2(r.center().x - g.size().x / 2.0, r.top() + 40.0), g, faint());
            let what = if look.pose == Pose::Ask { "waits for your answer" } else if look.busy { "working" } else { "idle" };
            let with = model.as_deref().map(|m| format!(" with {m}")).unwrap_or_default();
            if resp.on_hover_text(format!("{name}\n{}{with}: {what}. Click to see what it is doing.", kind.label())).clicked() {
                clicked = Some(key.clone());
            }
        }
        if more > 0 {
            let (r, resp) = ui.allocate_exact_size(vec2(116.0, 62.0), egui::Sense::click());
            let p = ui.painter();
            if resp.hovered() || resp.has_focus() {
                p.rect_filled(r, 8.0, Color32::from_white_alpha(10));
            }
            p.text(pos2(r.center().x, r.top() + 22.0), egui::Align2::CENTER_CENTER, format!("+{more}"), crate::style::display(24.0), bright());
            p.text(pos2(r.center().x, r.top() + 48.0), egui::Align2::CENTER_CENTER, if more == 1 { "more agent" } else { "more agents" }, egui::FontId::proportional(12.5), faint());
            if resp.on_hover_text("All of them are on the Agents page.").clicked() {
                clicked = Some(String::new());
            }
        }
    });
    clicked
}
