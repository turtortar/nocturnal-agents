//! The agents' marks: Claude's crab with its poses and movements,
//! Antigravity's star, cut from the logo, and the logos of Codex and OpenCode. All drawn solid: see-through parts showed their overlaps.

use eframe::egui::{self, Color32, Mesh, Painter, Pos2, Shape, Stroke, Vec2, pos2, vec2};
use nocturnal_core::agents::AgentKind;
use std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pose {
    Idle,
    Think,
    Bash,
    Scan,
    Write,
    Wave,
    Ask,
    Done,
    Error,
    Ouch,
    /// Dozing off; `Deep` after 5 minutes, `Deeper` after an hour.
    Nap,
    Deep,
    Deeper,
}

impl Pose {
    /// The same grouping as in the mod.
    pub fn of_tool(tool: &str) -> Pose {
        match tool {
            "AskUserQuestion" => Pose::Ask,
            "Read" | "Grep" | "Glob" => Pose::Scan,
            "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => Pose::Write,
            "WebFetch" | "WebSearch" | "Agent" | "Task" => Pose::Wave,
            t if t.starts_with("mcp__") => Pose::Wave,
            _ => Pose::Bash,
        }
    }

    /// `idle_s`: seconds since the agent last did something.
    pub fn resting(idle_s: u64) -> Pose {
        match idle_s {
            0..=60 => Pose::Idle,
            61..=300 => Pose::Nap,
            301..=3600 => Pose::Deep,
            _ => Pose::Deeper,
        }
    }
}

/// 0 → 1 → 0 once per `period`, softly.
fn swing(t: f32, period: f32) -> f32 {
    (1.0 - (TAU * t / period).cos()) / 2.0
}

/// Straight lines between (moment 0..1, value) pairs, repeated every `period`.
fn keys(t: f32, period: f32, k: &[(f32, f32)]) -> f32 {
    let p = (t / period).rem_euclid(1.0);
    let after = k.iter().position(|(at, _)| *at >= p).unwrap_or(k.len() - 1);
    let ((a, va), (b, vb)) = (k[after.saturating_sub(1)], k[after]);
    if b <= a { vb } else { va + (vb - va) * ((p - a) / (b - a)) }
}

/// A claw that snaps twice, then rests.
fn snap(t: f32, period: f32) -> f32 {
    keys(t, period, &[(0.0, 0.0), (0.08, 18.0), (0.16, 0.0), (0.24, 18.0), (0.32, 0.0), (1.0, 0.0)])
}

fn blink(t: f32, period: f32) -> f32 {
    keys(t, period, &[(0.0, 1.0), (0.9, 1.0), (0.94, 0.1), (1.0, 1.0)])
}

fn hop(age: f32, period: f32, times: f32) -> f32 {
    if age < period * times { keys(age, period, &[(0.0, 0.0), (0.4, -2.2), (0.7, 0.0), (1.0, 0.0)]) } else { 0.0 }
}

#[derive(Clone, Copy, PartialEq)]
enum Eyes {
    Normal,
    Wide,
    Happy,
    Dizzy,
    Wince,
    Sleep,
}

/// Where every part is, in the mod's units: the crab is 12 wide, stands on y = 11, its middle is x = 7.
struct Parts {
    crab: Vec2,
    /// Degrees, about the feet.
    tilt: f32,
    body: f32,
    eye: Vec2,
    lid: f32,
    arms: [f32; 2],
    legs: [f32; 2],
    eyes: Eyes,
}

/// `t` runs on for the loops; `age` is the time since this pose began.
fn parts(pose: Pose, t: f32, age: f32) -> Parts {
    let mut m = Parts { crab: Vec2::ZERO, tilt: 0.0, body: 0.0, eye: Vec2::ZERO, lid: 1.0, arms: [0.0; 2], legs: [0.0; 2], eyes: Eyes::Normal };
    let step = |period: f32| [-0.45 * swing(t, period), -0.45 * swing(t + period / 2.0, period)];
    match pose {
        Pose::Idle => {
            m.body = 0.2 * swing(t, 3.2);
            m.lid = blink(t, 4.4);
            m.arms = [snap(t, 9.0), snap(t + 5.0, 7.0)];
        }
        Pose::Think => {
            m.body = 0.2 * swing(t, 2.0);
            m.eye = vec2(-0.45 + 0.9 * swing(t, 2.4), -0.5);
            m.arms = [snap(t, 6.0), 38.0];
        }
        Pose::Bash => {
            m.crab.y = -0.35 * swing(t, 0.3);
            m.arms = [16.0 + snap(t, 2.4), 16.0 + snap(t + 1.2, 2.4)];
            m.legs = step(0.3);
            m.eye.x = keys(t, 1.2, &[(0.0, 0.0), (0.4, 0.0), (0.5, 0.45), (0.9, 0.45), (1.0, 0.0)]);
        }
        Pose::Scan => {
            m.eye.x = -0.45 + 0.9 * swing(t, 1.2);
            m.arms = [58.0, snap(t, 5.0)];
        }
        Pose::Write => {
            m.eye.y = 0.45;
            m.body = 0.2 * swing(t, 1.6);
            m.arms = [0.0, 26.0 + 5.0 * swing(t, 0.25)];
        }
        Pose::Wave => {
            m.tilt = 2.0 * (TAU * t / 1.2).sin();
            m.arms = [0.0, 55.0 + snap(t, 1.6)];
            m.lid = blink(t, 3.0);
        }
        Pose::Ask => {
            m.tilt = 4.0 * (TAU * t / 1.8).sin();
            m.arms = [0.0, 50.0 + snap(t, 3.0)];
            m.lid = blink(t, 3.0);
            m.eyes = Eyes::Wide;
        }
        Pose::Done => {
            m.crab.y = hop(age, 0.6, 3.0);
            m.body = 0.2 * swing(t, 3.0);
            m.arms = [75.0; 2];
            m.eyes = Eyes::Happy;
        }
        Pose::Error => {
            m.body = 0.4;
            m.crab.x = if age < 0.8 { 0.25 * (TAU * age / 0.4).sin() } else { 0.0 };
            m.arms = [-40.0; 2];
            m.eyes = Eyes::Dizzy;
        }
        Pose::Ouch => {
            m.crab.x = 0.25 * (TAU * t / 0.24).sin();
            m.arms = [45.0, 0.0];
            m.eyes = Eyes::Wince;
        }
        Pose::Nap => {
            m.body = 0.2 * swing(t, 4.5);
            m.arms = [-12.0; 2];
            m.tilt = keys(t, 9.0, &[(0.0, 0.0), (0.55, 0.0), (0.75, 3.0), (0.8, -1.5), (0.86, 0.0), (1.0, 0.0)]);
            // The lids sink, jump up a little, and sink lower.
            m.lid = keys(t, 60.0, &[(0.0, 0.9), (0.18, 0.72), (0.2, 0.93), (0.38, 0.59), (0.4, 0.83), (0.58, 0.43), (0.6, 0.72), (0.78, 0.25), (0.8, 0.49), (0.94, 0.13), (0.99, 0.08), (1.0, 0.9)]);
        }
        Pose::Deep => {
            m.body = 0.3 + 0.2 * swing(t, 6.0);
            m.arms = [-35.0; 2];
            m.eyes = Eyes::Sleep;
        }
        Pose::Deeper => {
            m.body = 1.2 + 0.2 * swing(t, 8.0);
            m.arms = [-55.0; 2];
            m.eyes = Eyes::Sleep;
        }
    }
    m
}

fn turn(v: Vec2, degrees: f32) -> Vec2 {
    let (s, c) = degrees.to_radians().sin_cos();
    vec2(v.x * c - v.y * s, v.x * s + v.y * c)
}

/// The colour of an agent that is not working: duller, but never see-through.
fn rest(c: Color32, back: Color32, awake: bool) -> Color32 {
    if awake { c } else { c.lerp_to_gamma(back, 0.3) }
}

/// The crab with its feet on `foot`; `h` is its height without raised claws.
pub fn crab(p: &Painter, foot: Pos2, h: f32, pose: Pose, t: f32, age: f32, color: Color32) {
    let u = h / 7.0;
    let m = parts(pose, t, age);
    // Units to screen: parts move in the body, the body in the crab.
    let at = |x: f32, y: f32| foot + (turn(vec2(x - 7.0, y - 11.0), m.tilt) + m.crab) * u;
    let quad = |x: f32, y: f32, w: f32, h: f32, c: Color32| {
        p.add(Shape::convex_polygon(vec![at(x, y), at(x + w, y), at(x + w, y + h), at(x, y + h)], c, Stroke::NONE));
    };
    let (light, dark) = (color.lerp_to_gamma(Color32::WHITE, 0.2), color.lerp_to_gamma(Color32::BLACK, 0.16));
    let ink = Color32::from_rgb(0x2B, 0x1A, 0x1C);
    let b = m.body;

    // The legs stand on the ground and start inside the body, so no gap can show.
    for (i, x) in [3.5, 5.5, 7.5, 9.5].into_iter().enumerate() {
        let top = 8.0 + b;
        quad(x, top, 1.0, 11.0 + m.legs[i % 2] - top, dark);
    }
    // Arms turn about their shoulder; a positive angle lifts them on both sides.
    for (i, (x, shoulder, side)) in [(1.0, 3.2, 1.0), (10.8, 10.8, -1.0)].into_iter().enumerate() {
        let arm = |px: f32, py: f32| {
            let v = turn(vec2(px - shoulder, py - 7.0), side * m.arms[i]);
            at(shoulder + v.x, 7.0 + b + v.y)
        };
        p.add(Shape::convex_polygon(vec![arm(x, 6.0), arm(x + 2.2, 6.0), arm(x + 2.2, 8.0), arm(x, 8.0)], color, Stroke::NONE));
    }
    quad(3.0, 4.0 + b, 8.0, 5.0, color);
    quad(3.0, 4.0 + b, 8.0, 0.55, light);
    quad(3.0, 8.5 + b, 8.0, 0.5, dark);

    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(pts.iter().map(|(x, y)| at(x + m.eye.x, y + b + m.eye.y)).collect(), Stroke::new((0.4 * u).max(1.0), ink)));
    };
    for x in [5.0, 8.0] {
        match m.eyes {
            Eyes::Normal | Eyes::Wide => {
                let (g, h) = if m.eyes == Eyes::Wide { (0.1, 2.4) } else { (0.0, 2.0) };
                let tall = h * m.lid;
                quad(x - g + m.eye.x, 6.5 - tall / 2.0 + b + m.eye.y, 1.0 + 2.0 * g, tall, ink);
            }
            Eyes::Happy => line(&[(x - 0.2, 7.0), (x + 0.5, 6.0), (x + 1.2, 7.0)]),
            Eyes::Dizzy => {
                line(&[(x - 0.1, 5.7), (x + 1.1, 7.0)]);
                line(&[(x + 1.1, 5.7), (x - 0.1, 7.0)]);
            }
            Eyes::Wince => {
                let (a, z) = if x < 6.0 { (x - 0.1, x + 1.1) } else { (x + 1.1, x - 0.1) };
                line(&[(a, 5.6), (z, 6.5), (a, 7.4)]);
            }
            Eyes::Sleep => line(&[(x - 0.2, 6.8), (x + 1.2, 6.8)]),
        }
    }
    extras(p, foot, u, pose, t);
}

/// What the crab holds or what floats beside it.
fn extras(p: &Painter, foot: Pos2, u: f32, pose: Pose, t: f32) {
    let at = |x: f32, y: f32| foot + vec2(x - 7.0, y - 11.0) * u;
    let (grey, blue, gold) = (Color32::from_rgb(0x99, 0x9F, 0xB8), Color32::from_rgb(0x7A, 0xA7, 0xD9), Color32::from_rgb(0xE8, 0xC1, 0x5A));
    let thin = |w: f32, c: Color32| Stroke::new((w * u).max(1.0), c);
    match pose {
        Pose::Think => {
            for (i, (x, y, r)) in [(11.6, 3.4, 0.35), (12.4, 2.6, 0.45), (13.2, 1.6, 0.6)].into_iter().enumerate() {
                p.circle_filled(at(x, y), r * u, grey.gamma_multiply(0.2 + 0.8 * swing(t - 0.3 * i as f32, 1.2)));
            }
        }
        Pose::Scan => {
            let sway = 0.12 * (TAU * t / 1.2).sin();
            p.circle_stroke(at(1.4 + sway, 4.6), 1.2 * u, thin(0.35, blue));
            p.line_segment([at(2.3 + sway, 5.5), at(3.0, 6.3)], thin(0.4, blue));
        }
        Pose::Write => {
            p.rect_filled(egui::Rect::from_two_pos(at(11.9, 8.2), at(13.7, 10.6)), 0.0, Color32::from_gray(0xEE));
            for (y, to) in [(9.0, 13.3), (9.7, 13.1), (10.3, 13.3)] {
                p.line_segment([at(12.3, y), at(to, y)], Stroke::new(0.2 * u, Color32::from_gray(0x99)));
            }
        }
        Pose::Ask => {
            let y = 0.6 - 0.4 * swing(t, 1.0);
            let hook = [(0.0, 1.2), (0.25, 0.4), (1.1, 0.0), (1.95, 0.35), (2.2, 1.1), (1.8, 1.9), (1.1, 2.4), (1.1, 3.1)];
            p.add(Shape::line(hook.iter().map(|(px, py)| at(11.0 + px * 0.8, y + py * 0.8)).collect(), thin(0.36, gold)));
            p.circle_filled(at(11.9, y + 3.4), 0.28 * u, gold);
        }
        Pose::Deep | Pose::Deeper => {
            for (x, y, size, late) in [(10.6, 3.6, 1.0, 0.6), (11.8, 2.4, 1.3, 1.4)] {
                let f = ((t - late) / 2.4).rem_euclid(1.0);
                let o = at(x + f, y - 2.0 * f);
                let z = [(0.0, 0.0), (1.2, 0.0), (0.0, 1.4), (1.2, 1.4)].map(|(zx, zy)| o + vec2(zx, zy) * size * u);
                p.add(Shape::line(z.to_vec(), thin(0.28, grey.gamma_multiply(if f < 0.3 { f / 0.3 } else { (1.0 - f) / 0.7 }))));
            }
            if pose == Pose::Deeper {
                p.circle_stroke(at(7.0, 9.2), 0.5 * u * (0.3 + 1.3 * swing(t, 3.5)), thin(0.2, blue));
            }
        }
        _ => {}
    }
}

/// The logo's star, `h` high around `mid`, brighter while Antigravity works.
pub fn star(p: &Painter, mid: Pos2, h: f32, busy: bool, back: Color32) {
    let angle = 0.0;
    const SIDE: usize = 64;
    let ctx = p.ctx();
    let id = egui::Id::unique("logo star");
    let tex = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let image = egui::ColorImage::from_rgba_unmultiplied([SIDE, SIDE], include_bytes!("../assets/star-64.rgba"));
        let tex = ctx.load_texture("star", image, egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    });
    // The logo's own colours, unless the user chose another for Antigravity.
    let c = crate::sky::color(AgentKind::Antigravity);
    let own = !crate::theme::PRESETS.iter().any(|p| p.2.c[13] == c);
    let full = if own { c.lerp_to_gamma(Color32::WHITE, 0.25) } else { Color32::WHITE };
    let tint = if busy { full } else { full.lerp_to_gamma(back, 0.45) };
    picture(p, tex.id(), mid, h, angle, tint);
}

/// A square picture with a small empty rim, `h` high without it.
fn picture(p: &Painter, tex: egui::TextureId, mid: Pos2, h: f32, angle: f32, tint: Color32) {
    let mut m = Mesh::with_texture(tex);
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        // The cut has an empty rim: 0.54 instead of 0.5 makes the star itself `h` high.
        let pos = mid + turn(vec2(x, y) * h * 0.54, angle);
        m.vertices.push(egui::epaint::Vertex { pos, uv: pos2((x + 1.0) / 2.0, (y + 1.0) / 2.0), color: tint });
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(Shape::mesh(m));
}

/// A logo in one colour: 64 x 64 bytes of opacity, drawn from `assets/<name>.svg` by
/// `scripts/make-marks.sh`.
#[derive(Debug, PartialEq)]
pub struct Logo {
    name: &'static str,
    mask: &'static [u8; 64 * 64],
}

static CODEX: Logo = Logo { name: "openai", mask: include_bytes!("../assets/openai-64.a8") };
static OPENCODE: Logo = Logo { name: "opencode", mask: include_bytes!("../assets/opencode-64.a8") };
pub fn logo(p: &Painter, mid: Pos2, h: f32, l: &'static Logo, c: Color32) {
    let ctx = p.ctx();
    let id = egui::Id::unique(("logo", l.name));
    let tex = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let white: Vec<u8> = l.mask.iter().flat_map(|a| [255, 255, 255, *a]).collect();
        let tex = ctx.load_texture(l.name, egui::ColorImage::from_rgba_unmultiplied([64, 64], &white), egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    });
    picture(p, tex.id(), mid, h, 0.0, c);
}

/// The logos of other agent programs (`agents::HARNESSES`), one colour each: from simple-icons
/// (CC0) and LobeHub icons (MIT), in the brand's colour; None = a black-and-white logo, drawn in
/// the text colour as it looks in its own app. Those without a logo show their two-letter mark.
static HARNESS_LOGOS: [(&str, Option<u32>, Logo); 11] = [
    ("Gemini CLI", Some(0x8E75B2), Logo { name: "geminicli", mask: include_bytes!("../assets/geminicli-64.a8") }),
    ("Copilot CLI", None, Logo { name: "copilot", mask: include_bytes!("../assets/copilot-64.a8") }),
    ("Cursor Agent", None, Logo { name: "cursor", mask: include_bytes!("../assets/cursor-64.a8") }),
    ("Qwen Code", Some(0x6950EF), Logo { name: "qwen", mask: include_bytes!("../assets/qwen-64.a8") }),
    ("Cline", None, Logo { name: "cline", mask: include_bytes!("../assets/cline-64.a8") }),
    ("Amp", Some(0xF34E3F), Logo { name: "amp", mask: include_bytes!("../assets/amp-64.a8") }),
    ("Goose", None, Logo { name: "goose", mask: include_bytes!("../assets/goose-64.a8") }),
    ("Kiro", Some(0x9046FF), Logo { name: "kiro", mask: include_bytes!("../assets/kiro-64.a8") }),
    ("Kilo Code", None, Logo { name: "kilocode", mask: include_bytes!("../assets/kilocode-64.a8") }),
    ("OpenHands", None, Logo { name: "openhands", mask: include_bytes!("../assets/openhands-64.a8") }),
    ("Grok CLI", None, Logo { name: "grok", mask: include_bytes!("../assets/grok-64.a8") }),
];

pub fn harness_logo(name: &str) -> Option<(&'static Logo, Color32)> {
    let (_, brand, logo) = HARNESS_LOGOS.iter().find(|l| l.0 == name)?;
    let c = brand.map_or_else(crate::style::ink, |v| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8));
    Some((logo, c))
}

/// The logo of an agent that has no mark of its own here.
pub fn own_logo(kind: AgentKind) -> &'static Logo {
    if kind == AgentKind::Codex { &CODEX } else { &OPENCODE }
}

/// Colab's own logo (`assets/colab-logo.svg`, drawn by `scripts/make-marks.sh`), `r` is half its
/// width. Dimmed for a session that is not connected.
pub fn colab_logo(p: &Painter, mid: Pos2, r: f32, dim: bool) {
    const SIDE: usize = 96;
    let ctx = p.ctx();
    let id = egui::Id::unique("colab logo");
    let tex = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let image = egui::ColorImage::from_rgba_unmultiplied([SIDE, SIDE], include_bytes!("../assets/colab-96.rgba"));
        let tex = ctx.load_texture("colab", image, egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    });
    let tint = if dim { Color32::from_white_alpha(150) } else { Color32::WHITE };
    let uv = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    p.image(tex.id(), egui::Rect::from_center_size(mid, Vec2::splat(2.0 * r)), uv, tint);
}

/// What a Colab session runs on, read from "GPU / L4 / STANDARD": (short name, its colour).
pub fn chip_of(hardware: &str) -> (&'static str, Color32) {
    let h = hardware.to_uppercase();
    let known: [(&str, &str, u32); 7] = [("H100", "H100", 0xB2_8C_FF), ("A100", "A100", 0xE8_B5_3A), ("L4", "L4", 0x3F_B6_A8), ("T4", "T4", 0x76_B9_00), ("V100", "V100", 0x5F_C8_6E), ("TPU", "TPU", 0x4C_8D_F6), ("GPU", "GPU", 0x76_B9_00)];
    let hit = known.iter().find(|k| h.split([' ', '/']).any(|w| w.starts_with(k.0)));
    let (name, rgb) = hit.map_or(("CPU", 0x6B_74_87), |k| (k.1, k.2));
    (name, Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8))
}

/// A processor chip with its name on it, `side` wide.
pub fn chip(p: &Painter, mid: Pos2, side: f32, name: &str, c: Color32) {
    let body = egui::Rect::from_center_size(mid, Vec2::splat(side * 0.74));
    let pin = Stroke::new((side * 0.05).max(1.0), c);
    for k in 0..3 {
        let f = 0.25 + 0.25 * k as f32;
        let (x, y) = (body.left() + body.width() * f, body.top() + body.height() * f);
        p.line_segment([pos2(x, body.top() - side * 0.1), pos2(x, body.bottom() + side * 0.1)], pin);
        p.line_segment([pos2(body.left() - side * 0.1, y), pos2(body.right() + side * 0.1, y)], pin);
    }
    p.rect_filled(body, side * 0.12, c);
    let size = side * if name.len() > 3 { 0.27 } else { 0.34 };
    p.text(mid, egui::Align2::CENTER_CENTER, name, crate::style::strong(size), crate::theme::readable_on(c));
}

/// A Colab session's mark: its hardware while it is connected, else Colab's own logo.
pub fn colab(p: &Painter, mid: Pos2, side: f32, hardware: &str, connected: bool) {
    if connected {
        let (name, c) = chip_of(hardware);
        chip(p, mid, side, name, c);
    } else {
        colab_logo(p, mid, side * 0.5, false);
    }
}

/// Another agent program: its two-letter mark on a rounded tile, `side` wide.
pub fn monogram(p: &Painter, mid: Pos2, side: f32, name: &str, c: Color32) {
    let short = nocturnal_core::agents::HARNESSES.iter().find(|h| h.0 == name).map_or("?", |h| h.1);
    p.rect_filled(egui::Rect::from_center_size(mid, Vec2::splat(side)), side * 0.24, c);
    p.text(mid, egui::Align2::CENTER_CENTER, short, crate::style::strong(side * 0.55), crate::theme::readable_on(c));
}

/// What an agent looks like now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub busy: bool,
    pub pose: Pose,
    /// Seconds in this pose.
    pub age: f32,
    /// Seconds since it began or stopped working.
    pub turned: f32,
}

/// Any agent's mark standing on `foot`, `h` high.
pub fn agent(p: &Painter, foot: Pos2, h: f32, kind: AgentKind, look: Look, back: Color32) {
    let c = rest(crate::sky::color(kind), back, look.busy || look.pose == Pose::Ask || look.pose == Pose::Done);
    match kind {
        // A still picture of the pose: nothing here moves.
        AgentKind::ClaudeCode => crab(p, foot, h, look.pose, 0.0, look.age, c),
        AgentKind::Antigravity => star(p, foot - vec2(0.0, h / 2.0), h, look.busy, back),
        AgentKind::Codex | AgentKind::OpenCode => logo(p, foot - vec2(0.0, h / 2.0), h, own_logo(kind), c),
        AgentKind::Colab => colab_logo(p, foot - vec2(0.0, h / 2.0), h * 0.55, !look.busy),
        AgentKind::Other(name) => match harness_logo(name) {
            Some((l, own)) => logo(p, foot - vec2(0.0, h / 2.0), h, l, rest(own, back, look.busy)),
            None => monogram(p, foot - vec2(0.0, h / 2.0), h, name, rest(crate::style::faint(), back, look.busy)),
        },
    }
}

/// The small mark used in lists.
pub fn mark(ui: &mut egui::Ui, kind: AgentKind, look: Look) {
    let (r, _) = ui.allocate_exact_size(vec2(36.0, 26.0), egui::Sense::hover());
    let h = if kind == AgentKind::ClaudeCode { 15.0 } else { 20.0 };
    agent(ui.painter(), pos2(r.center().x, r.bottom() - 2.0), h, kind, look, crate::style::page());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poses_follow_the_work_and_stay_in_shape() {
        assert_eq!(["Grep", "Edit", "Bash", "mcp__x"].map(Pose::of_tool), [Pose::Scan, Pose::Write, Pose::Bash, Pose::Wave]);
        assert_eq!([0, 61, 301, 3601].map(Pose::resting), [Pose::Idle, Pose::Nap, Pose::Deep, Pose::Deeper]);
        for pose in [Pose::Idle, Pose::Nap, Pose::Bash, Pose::Done, Pose::Ask, Pose::Deeper] {
            for i in 0..400 {
                let t = i as f32 * 0.17;
                let m = parts(pose, t, t);
                assert!((0.0..=1.0).contains(&m.lid) && m.arms.iter().all(|a| a.abs() <= 95.0) && m.crab.y.abs() < 2.3, "{pose:?} at {t}");
            }
        }
    }
}
