//! Colours: twenty-two the user can choose one by one, presets, own themes, and a theme that follows
//! the hour. Every other colour in the window is mixed from these.

use crate::style;
use eframe::egui::{self, Color32};
use nocturnal_core::config::{OwnTheme, Settings};
use std::cell::Cell;

pub const COUNT: usize = 22;

/// (key in the settings, name, what it colours). The order is that of `Palette::c`.
pub const PARTS: [(&str, &str, &str); COUNT] = [
    ("sidebar", "Sidebar", ""),
    ("page", "Page", "The background"),
    ("cards", "Cards", "Boxes, buttons and menus"),
    ("lines", "Lines", "Borders and dividers"),
    ("text", "Text", ""),
    ("faint", "Faint text", "Explanations"),
    ("accent", "Accent", "Switches and main buttons"),
    ("warning", "Warnings", ""),
    ("error", "Errors", "Also important questions"),
    ("sky_top", "Sky, top", "Home"),
    ("sky_bottom", "Sky, horizon", "Home"),
    ("moon", "Moon", "Lit while the PC is kept awake"),
    ("claude", "Claude", "The crab and its processes"),
    ("antigravity", "Antigravity", "The star and its processes"),
    ("colab", "Colab", ""),
    ("codex", "Codex", "Its mark and its processes"),
    ("opencode", "OpenCode", "Its mark and its processes"),
    ("success", "Success", "Added lines and what went well"),
    ("fields", "Text fields", "Also code blocks"),
    ("stars", "Stars", "The night sky on Home"),
    ("agents", "Other agents", "Gemini CLI, Copilot and the rest"),
    ("servers", "Servers", "Tailnet devices"),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub c: [Color32; COUNT],
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const fn preset(v: [u32; COUNT]) -> Palette {
    let mut c = [Color32::BLACK; COUNT];
    let mut i = 0;
    while i < COUNT {
        c[i] = hex(v[i]);
        i += 1;
    }
    Palette { c }
}

pub const NIGHT: Palette = preset([0x0A0D21, 0x0E122B, 0x181D3D, 0x293058, 0xE6EAFA, 0x9CA6CC, 0x9FE8E0, 0xF4CB74, 0xFF8F88, 0x0E122B, 0x221B4C, 0x9FE8E0, 0xEE7F61, 0x6FB4FF, 0xB9A8EC, 0x7FD8A6, 0xD5D9E8, 0x8FDDA8, 0x0A0D21, 0xE6EAFA, 0xF2A6C8, 0x7FD0E8]);

/// (key, name, colours)
pub const PRESETS: [(&str, &str, Palette); 7] = [
    ("night", "Night", NIGHT),
    ("black", "Midnight Black", preset([0x000000, 0x050506, 0x131318, 0x2C2C35, 0xF0F0F3, 0xA6A6B2, 0x8AB4F8, 0xF2C66D, 0xFF8A84, 0x000000, 0x12121C, 0xDDE3F2, 0xEE7F61, 0x6FB4FF, 0xB9A8EC, 0x7FD8A6, 0xDADADF, 0x8FDDA8, 0x000000, 0xF0F0F3, 0xF2A6C8, 0x7FD0E8])),
    ("aurora", "Aurora", preset([0x07161A, 0x0A1E22, 0x123035, 0x225054, 0xE2F5EF, 0x97C0B7, 0x6EE7B0, 0xF2D06B, 0xFF9A90, 0x081828, 0x0F4A48, 0xB8F5D0, 0xF28C6C, 0x7FC4FF, 0xC3B2F2, 0xB5E887, 0xD9E6E2, 0x9BE8B8, 0x07161A, 0xE2F5EF, 0xF4A8CC, 0x86D4EC])),
    ("sunset", "Sunset", preset([0x1A0E1D, 0x241326, 0x392035, 0x5A3350, 0xFBE9E4, 0xD3ABB3, 0xFFB27A, 0xFFD166, 0xFF9090, 0x2A1538, 0x7A3149, 0xFFD9A0, 0xFF8F6B, 0x97C5FF, 0xD6B9F6, 0xA3DDB2, 0xF0DCD6, 0xA3E0B5, 0x1A0E1D, 0xFBE9E4, 0xF7AFD0, 0x8ED3F0])),
    ("graphite", "Graphite", preset([0x1E1F22, 0x26272B, 0x323338, 0x4A4C53, 0xECECEE, 0xA9ABB2, 0x9CC4FF, 0xF2C66D, 0xFF8E88, 0x2A2B30, 0x45474F, 0xE6E6EA, 0xF0876A, 0x7DBBFF, 0xC4B6F0, 0x86DBAA, 0xDCDCE0, 0x8FDDA8, 0x1E1F22, 0xECECEE, 0xF4ABCB, 0x86D4EC])),
    ("daylight", "Daylight", preset([0xD9E1EF, 0xF8FAFD, 0xE7EDF7, 0xAEBBD2, 0x141C34, 0x414B68, 0x0B6E69, 0x7A4F00, 0xB3261E, 0xBFE0FA, 0xFBE6D4, 0xFFFDF6, 0xB8492A, 0x1B64BF, 0x6548B8, 0x1D6B45, 0x4A4F63, 0x1B6B3A, 0xD9E1EF, 0x414B68, 0xA3306E, 0x0E6A85])),
    // A day theme that is easier on the eyes in a dim room.
    ("overcast", "Overcast", preset([0xBFC6D1, 0xD3D9E2, 0xC6CDD8, 0x98A2B3, 0x10172B, 0x38425A, 0x0A5F5A, 0x6B4300, 0x9C1F18, 0xA9C4DE, 0xE0CFC0, 0xFAF6EA, 0x9A3A1E, 0x13529E, 0x52389A, 0x175A39, 0x3A3F52, 0x175A39, 0xE2E7EE, 0x38425A, 0x8A2459, 0x0B566C])),
];

/// Presets no longer offered: own themes made from them keep their look.
const RETIRED: [(&str, Palette); 3] = [
    ("grove", preset([0x080C0A, 0x0E1511, 0x17211B, 0x2A3A31, 0xECF0EE, 0x8C9590, 0x58C78B, 0xFEBC31, 0xFF6D70, 0x0B1310, 0x163526, 0xE4D7A0, 0xEE7F61, 0x6FB4FF, 0xC3B2F2, 0x8FE0C8, 0xD5D9E8, 0x9BE3B0, 0x121915, 0xECF0EE, 0xF2A6C8, 0x86D4EC])),
    ("obsidian", preset([0x060606, 0x0C0C0C, 0x191919, 0x2E2E2E, 0xEBEBEB, 0x8C8C8C, 0xE3BE1F, 0xF5A524, 0xFF6C6E, 0x070707, 0x2A2310, 0xF2D675, 0xEE7F61, 0x6FB4FF, 0xB9A8EC, 0x7FD8A6, 0xD5D5D5, 0x8FDDA8, 0x131313, 0xEBEBEB, 0xF2A6C8, 0x7FD0E8])),
    ("contrast", preset([0x000000, 0x000000, 0x161616, 0x8C8C8C, 0xFFFFFF, 0xDADADA, 0x00E5FF, 0xFFD400, 0xFF7A7A, 0x000000, 0x000000, 0xFFFFFF, 0xFF9A7A, 0x7CC4FF, 0xD0B8FF, 0x8CFFB0, 0xFFFFFF, 0x8CFFB0, 0x000000, 0xFFFFFF, 0xFF9AD5, 0x7FE3FF])),
];

pub fn preset_of(key: &str) -> Option<&'static Palette> {
    PRESETS.iter().find(|p| p.0 == key).map(|p| &p.2)
}

fn parse(s: &str) -> Option<Color32> {
    u32::from_str_radix(s.strip_prefix('#').filter(|h| h.len() == 6)?, 16).ok().map(hex)
}

pub fn write(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// A theme by its key or the name of an own one. Anything unknown is Night.
pub fn named(s: &Settings, name: &str) -> Palette {
    if let Some(p) = preset_of(name) {
        return *p;
    }
    let Some(own) = s.own_themes.get(name) else { return NIGHT };
    let mut p = preset_of(&own.base).or_else(|| RETIRED.iter().find(|r| r.0 == own.base).map(|r| &r.1)).copied().unwrap_or(NIGHT);
    for (slot, (key, ..)) in p.c.iter_mut().zip(PARTS) {
        if let Some(c) = own.colors.get(key).and_then(|c| parse(c)) {
            *slot = c;
        }
    }
    p
}

thread_local! {
    static NOW: Cell<Palette> = const { Cell::new(NIGHT) };
}

/// Use the theme the settings ask for; cheap when nothing changed.
pub fn follow(ctx: &egui::Context, s: &Settings) {
    let p = named(s, &s.theme);
    if NOW.replace(p) != p {
        style::paint(ctx);
    }
}

pub fn part(i: usize) -> Color32 {
    NOW.get().c[i]
}

/// WCAG: 1 = the same brightness, 21 = black on white. 4.5 is the usual minimum for text.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (light(a) + 0.05, light(b) + 0.05);
    a.max(b) / a.min(b)
}

fn light(c: Color32) -> f32 {
    let l = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * l(c.r()) + 0.7152 * l(c.g()) + 0.0722 * l(c.b())
}

fn is_light(p: &Palette) -> bool {
    light(p.c[1]) > 0.4
}

pub fn now_light() -> bool {
    is_light(&NOW.get())
}

/// Black or white, whichever can be read on `back`.
pub fn readable_on(back: Color32) -> Color32 {
    let dark = Color32::from_rgb(0x08, 0x0B, 0x1A);
    if contrast(dark, back) >= contrast(Color32::WHITE, back) { dark } else { Color32::WHITE }
}

/// What is hard to read in this palette, in words.
pub fn hard_to_read(p: &Palette) -> Vec<String> {
    let backs = [(1, "the page"), (0, "the sidebar"), (2, "cards")];
    let mut out = Vec::new();
    for i in [4, 5, 7, 8] {
        for (b, name) in backs {
            if contrast(p.c[i], p.c[b]) < 4.5 {
                out.push(format!("{} on {name}", PARTS[i].1));
            }
        }
    }
    if contrast(p.c[6], p.c[1]) < 3.0 {
        out.push("Accent on the page".into());
    }
    if contrast(p.c[4], p.c[9]).min(contrast(p.c[4], p.c[10])) < 4.5 {
        out.push("Text on the sky".into());
    }
    out
}

/// Change one colour. A preset is never changed: an own theme is made from it and chosen.
fn set_color(s: &mut Settings, i: usize, c: Option<Color32>) {
    if !s.own_themes.contains_key(&s.theme) {
        let base = if preset_of(&s.theme).is_some() { s.theme.clone() } else { "night".into() };
        let label = PRESETS.iter().find(|p| p.0 == base).map_or("Night", |p| p.1);
        let name = (1..).map(|n| if n == 1 { format!("My {label}") } else { format!("My {label} {n}") }).find(|n| !s.own_themes.contains_key(n)).unwrap_or_default();
        s.own_themes.insert(name.clone(), OwnTheme { base, ..OwnTheme::default() });
        s.theme = name;
    }
    let Some(own) = s.own_themes.get_mut(&s.theme) else { return };
    match c {
        Some(c) => drop(own.colors.insert(PARTS[i].0.into(), write(c))),
        None => drop(own.colors.remove(PARTS[i].0)),
    }
}

/// A small picture of a theme: sky, sidebar, card, accent. True = clicked.
fn tile(ui: &mut egui::Ui, name: &str, p: &Palette, on: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(104.0, 84.0), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
    let pic = egui::Rect::from_min_size(r.min, egui::vec2(104.0, 60.0));
    let d = ui.painter();
    d.rect_filled(pic, 8.0, p.c[1]);
    d.rect_filled(egui::Rect::from_min_size(pic.min, egui::vec2(26.0, 60.0)), egui::CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 }, p.c[0]);
    d.rect_filled(egui::Rect::from_min_size(pic.min + egui::vec2(26.0, 0.0), egui::vec2(78.0, 24.0)), egui::CornerRadius { nw: 0, sw: 0, ne: 8, se: 0 }, p.c[10]);
    d.circle_filled(pic.min + egui::vec2(90.0, 12.0), 6.0, p.c[11]);
    d.rect_filled(egui::Rect::from_min_size(pic.min + egui::vec2(33.0, 31.0), egui::vec2(40.0, 4.0)), 2.0, p.c[4]);
    d.rect_filled(egui::Rect::from_min_size(pic.min + egui::vec2(33.0, 39.0), egui::vec2(30.0, 3.0)), 1.5, p.c[5]);
    d.rect_filled(egui::Rect::from_min_size(pic.min + egui::vec2(33.0, 47.0), egui::vec2(22.0, 7.0)), 3.5, p.c[6]);
    d.rect_filled(egui::Rect::from_min_size(pic.min + egui::vec2(78.0, 47.0), egui::vec2(9.0, 7.0)), 1.0, p.c[12]);
    let edge = if on { egui::Stroke::new(2.0, style::accent()) } else if resp.hovered() || resp.has_focus() { egui::Stroke::new(1.0, style::faint()) } else { egui::Stroke::new(1.0, style::edge()) };
    d.rect_stroke(pic, 8.0, edge, egui::StrokeKind::Outside);
    if on {
        // A tick on the chosen one: the outline alone was easy to miss.
        let at = pic.left_top() + egui::vec2(13.0, 13.0);
        d.circle(at, 9.0, style::accent(), egui::Stroke::new(1.5, style::page()));
        d.text(at, egui::Align2::CENTER_CENTER, style::icon::CHECK, style::icons(10.0), style::on_accent());
    }
    let mut job = egui::text::LayoutJob::simple_singleline(name.into(), egui::FontId::proportional(12.5), if on { style::ink() } else { style::faint() });
    job.wrap = egui::text::TextWrapping::truncate_at_width(104.0);
    let g = d.layout_job(job);
    d.galley(egui::pos2(pic.center().x - g.size().x / 2.0, pic.bottom() + 5.0), g, style::ink());
    resp.clicked()
}

/// Give an own theme another name, if that is free.
fn rename(s: &mut Settings, from: &str, to: &str) {
    let n = to.trim().to_string();
    let free = !n.is_empty() && preset_of(&n).is_none() && !s.own_themes.contains_key(&n);
    if free && let Some(t) = s.own_themes.remove(from) {
        s.own_themes.insert(n.clone(), t);
        if s.theme == from {
            s.theme = n;
        }
    }
}

/// Where (theme, the name being typed for it) is kept.
fn draft() -> egui::Id {
    egui::Id::unique("theme name")
}

/// The user left the page or chose another theme while typing a name: it counts.
pub fn finish_name(ctx: &egui::Context, s: &mut Settings) {
    if let Some((from, name)) = ctx.data_mut(|d| d.remove_temp::<(String, String)>(draft())) {
        rename(s, &from, &name);
    }
}

/// The themes part of the settings.
pub fn settings_ui(ui: &mut egui::Ui, s: &mut Settings) {
    let before = s.theme.clone();
    style::group(ui, style::icon::COLOURS, "Theme");
    ui.add_space(6.0);
    let own: Vec<String> = s.own_themes.keys().cloned().collect();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(12.0, 10.0);
        for (key, name, p) in &PRESETS {
            if tile(ui, name, p, s.theme == *key) {
                s.theme = (*key).into();
            }
        }
        for name in &own {
            if tile(ui, name, &named(s, name), s.theme == *name) {
                s.theme = name.clone();
            }
        }
    });
    ui.add_space(6.0);
    if s.theme != before {
        finish_name(ui.ctx(), s);
    }

    style::group(ui, style::icon::COLOURS, "Colours");
    let mine = s.own_themes.get(&s.theme).cloned();
    match &mine {
        None => drop(ui.weak("Change any colour: the preset stays, and your version becomes a theme of its own.")),
        Some(o) => {
            ui.horizontal(|ui| {
                ui.label("Name");
                let mut name = ui.data(|d| d.get_temp::<(String, String)>(draft())).filter(|d| d.0 == s.theme).map_or_else(|| s.theme.clone(), |d| d.1);
                let r = ui.add(egui::TextEdit::singleline(&mut name).char_limit(40).desired_width(200.0));
                if ui.memory(|m| m.has_focus(r.id)) {
                    // Also while another program is in front: `r.has_focus()` is false then.
                    ui.data_mut(|d| d.insert_temp(draft(), (s.theme.clone(), name)));
                } else if r.lost_focus() {
                    ui.data_mut(|d| d.remove::<(String, String)>(draft()));
                    rename(s, &s.theme.clone(), &name);
                }
                if ui.add(style::danger("Delete this theme")).clicked() {
                    s.own_themes.remove(&s.theme);
                    s.theme = if preset_of(&o.base).is_some() { o.base.clone() } else { "night".into() };
                }
            });
        }
    }
    let p = named(s, &s.theme);
    let bad = hard_to_read(&p);
    if !bad.is_empty() {
        ui.colored_label(style::warn(), format!("Hard to read: {}.", bad.join(", ")));
    }
    // Compact rows, two side by side: swatch, name, value. What a colour is for shows on hover.
    let parts: Vec<(usize, &(&str, &str, &str))> = PARTS.iter().enumerate().collect();
    for pair in parts.chunks(2) {
        ui.columns(2, |cols| {
            for (ui, &(i, (key, name, about))) in cols.iter_mut().zip(pair) {
                let mut rgb = [p.c[i].r(), p.c[i].g(), p.c[i].b()];
                let changed = mine.as_ref().is_some_and(|o| o.colors.contains_key(*key));
                let r = egui::Frame::new().fill(style::card()).corner_radius(8).inner_margin(egui::Margin::symmetric(10, 5)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        // A thin edge, so a swatch the colour of the card still shows.
                        ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.0, style::edge());
                        if ui.color_edit_button_srgb(&mut rgb).changed() {
                            set_color(s, i, Some(Color32::from_rgb(rgb[0], rgb[1], rgb[2])));
                        }
                        ui.add(egui::Label::new(*name).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if changed && ui.small_button("Reset").clicked() {
                                set_color(s, i, None);
                            }
                            ui.weak(egui::RichText::new(write(p.c[i])).monospace());
                        });
                    });
                });
                if !about.is_empty() {
                    r.response.on_hover_text(*about);
                }
            }
        });
        ui.add_space(6.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_can_be_read() {
        for (key, _, p) in &PRESETS {
            assert_eq!(hard_to_read(p), Vec::<String>::new(), "{key}");
            assert!(contrast(readable_on(p.c[6]), p.c[6]) >= 4.5, "{key}: the text on main buttons");
            for agent in (12..17).chain([20, 21]) {
                assert!(contrast(p.c[agent], p.c[1]) >= 4.5, "{key}: {}", PARTS[agent].1);
            }
        }
        assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 0.1);
    }

    #[test]
    fn changing_a_preset_makes_an_own_theme_and_reset_goes_back() {
        let mut s = Settings { theme: "sunset".into(), ..Settings::default() };
        set_color(&mut s, 6, Some(Color32::from_rgb(1, 2, 3)));
        assert_eq!(s.theme, "My Sunset");
        assert_eq!((named(&s, &s.theme).c[6], named(&s, &s.theme).c[0]), (Color32::from_rgb(1, 2, 3), preset_of("sunset").map_or(Color32::BLACK, |p| p.c[0])));
        assert!(s.validate().is_ok());
        set_color(&mut s, 6, None);
        assert_eq!(Some(&named(&s, "My Sunset")), preset_of("sunset"));
        s.theme = "sunset".into();
        set_color(&mut s, 0, Some(Color32::WHITE));
        assert_eq!(s.theme, "My Sunset 2");
        assert_eq!(named(&s, "gone"), NIGHT);
    }
}
