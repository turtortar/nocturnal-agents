//! The app's look, taken from its logo: a navy night, moonlight aqua for what you can press,
//! crab orange only for Claude. On Windows its own fonts: Bahnschrift (the road-sign face) for headlines and
//! readings, Segoe UI for reading, Segoe icons. On Linux the shipped Noto Sans.

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{self, Color32, CornerRadius, FontData, FontFamily, FontId, Margin, Response, RichText, Sense, Stroke, TextStyle, pos2, vec2};
use std::sync::Arc;

use crate::theme;

pub const OS: &str = if cfg!(windows) { "Windows" } else { "Linux" };

// The colours of the theme in use (see `theme.rs`).
pub fn nav() -> Color32 {
    theme::part(0)
}
pub fn page() -> Color32 {
    theme::part(1)
}
pub fn card() -> Color32 {
    theme::part(2)
}
pub fn edge() -> Color32 {
    theme::part(3)
}
pub fn ink() -> Color32 {
    theme::part(4)
}
pub fn faint() -> Color32 {
    theme::part(5)
}
/// The one accent, for what can be pressed.
pub fn accent() -> Color32 {
    theme::part(6)
}
pub fn warn() -> Color32 {
    theme::part(7)
}
pub fn alert() -> Color32 {
    theme::part(8)
}
/// Added lines in a change.
pub fn added() -> Color32 {
    theme::part(17)
}
/// Text fields and code blocks.
pub fn fields() -> Color32 {
    theme::part(18)
}
fn hover() -> Color32 {
    card().lerp_to_gamma(ink(), 0.07)
}
/// The strongest text: headlines, what is chosen.
pub fn bright() -> Color32 {
    ink().lerp_to_gamma(if theme::now_light() { Color32::BLACK } else { Color32::WHITE }, 0.7)
}
/// Text on the accent colour.
pub fn on_accent() -> Color32 {
    theme::readable_on(accent())
}
/// The user's messages.
pub fn bubble() -> Color32 {
    card().lerp_to_gamma(accent(), 0.16)
}

/// The signs: on Windows from its own icon font (the code points are the same in Segoe Fluent and MDL2), elsewhere from
/// the fonts shipped with the app.
pub mod icon {
    pub const HOME: &str = if cfg!(windows) { "\u{E708}" } else { "☾" }; // the moon ("quiet hours")
    pub const AGENTS: &str = if cfg!(windows) { "\u{E716}" } else { "♟" };
    pub const RESOURCES: &str = if cfg!(windows) { "\u{E9D9}" } else { "🗠" };
    pub const SETTINGS: &str = if cfg!(windows) { "\u{E713}" } else { "⚙" };
    pub const WARNING: &str = if cfg!(windows) { "\u{E7BA}" } else { "⚠" };
    pub const SHIELD: &str = if cfg!(windows) { "\u{EA18}" } else { "🛡" };
    pub const HEAT: &str = if cfg!(windows) { "\u{E9CA}" } else { "🌡" };
    pub const BATTERY: &str = if cfg!(windows) { "\u{E83F}" } else { "🗲" };
    pub const SCREEN: &str = if cfg!(windows) { "\u{E7F4}" } else { "🖵" };
    pub const UNDO: &str = if cfg!(windows) { "\u{E7A7}" } else { "⮌" };
    pub const APP: &str = if cfg!(windows) { "\u{E71D}" } else { "🗔" };
    pub const HISTORY: &str = if cfg!(windows) { "\u{E81C}" } else { "🕘" };
    pub const MOVE: &str = if cfg!(windows) { "\u{E768}" } else { "▶" }; // "play"
    pub const PAUSE: &str = if cfg!(windows) { "\u{E769}" } else { "⏸" };
    pub const COLOURS: &str = if cfg!(windows) { "\u{E790}" } else { "🖌" };
    pub const SERVERS: &str = if cfg!(windows) { "\u{E968}" } else { "🖧" };
    pub const DEVICE: &str = if cfg!(windows) { "\u{E7F8}" } else { "💻" };
    pub const CODE: &str = if cfg!(windows) { "\u{E943}" } else { "⌘" };
    pub const INFO: &str = if cfg!(windows) { "\u{E946}" } else { "ⓘ" };
    pub const CHECK: &str = if cfg!(windows) { "\u{E73E}" } else { "✓" };
    #[cfg(all(test, target_os = "linux"))]
    pub const ALL: [&str; 20] = [HOME, AGENTS, RESOURCES, SETTINGS, WARNING, SHIELD, HEAT, BATTERY, SCREEN, UNDO, APP, HISTORY, MOVE, PAUSE, COLOURS, SERVERS, DEVICE, CODE, INFO, CHECK];
}

fn family(name: &str) -> FontFamily {
    FontFamily::Name(name.into())
}

pub fn display(size: f32) -> FontId {
    FontId::new(size, family("display"))
}

pub fn strong(size: f32) -> FontId {
    FontId::new(size, family("strong"))
}

pub fn icons(size: f32) -> FontId {
    FontId::new(size, family("icons"))
}

#[cfg(windows)]
pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_default().join("Fonts");
    let load = |fonts: &mut egui::FontDefinitions, files: &[&str]| {
        files.iter().find_map(|f| {
            let bytes = std::fs::read(dir.join(f)).ok()?;
            fonts.font_data.insert((*f).to_string(), Arc::new(FontData::from_owned(bytes)));
            Some((*f).to_string())
        })
    };
    if let Some(body) = load(&mut fonts, &["segoeui.ttf"]) {
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, body);
    }
    // Every named family falls back to the body fonts, so a missing file only costs the look.
    let base = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for (name, files) in [("display", &["bahnschrift.ttf"][..]), ("strong", &["seguisb.ttf"]), ("icons", &["SegoeIcons.ttf", "segmdl2.ttf"])] {
        let list = load(&mut fonts, files).into_iter().chain(base.iter().cloned()).collect();
        fonts.families.insert(family(name), list);
    }
    ctx.set_fonts(fonts);
    paint(ctx);
}

#[cfg(target_os = "linux")]
pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    paint(ctx);
}

/// The fonts shipped with the app: no two Linux systems have the same ones. Scripts they lack come from the system
/// (the `system_fonts` feature of the window library).
#[cfg(target_os = "linux")]
fn fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let shipped: [(&str, &'static [u8]); 4] = [
        ("text", include_bytes!("../assets/fonts/NotoSans-Regular.ttf")),
        ("bold", include_bytes!("../assets/fonts/NotoSans-Bold.ttf")),
        ("signs", include_bytes!("../assets/fonts/NotoSansSymbols.ttf")),
        ("more signs", include_bytes!("../assets/fonts/NotoSansSymbols2.ttf")),
    ];
    for (name, bytes) in shipped {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
    }
    let library = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let family_of = |first: &[&str]| first.iter().map(|n| (*n).to_owned()).chain(library.iter().cloned()).collect::<Vec<_>>();
    fonts.families.insert(FontFamily::Proportional, family_of(&["text", "signs", "more signs"]));
    for name in ["display", "strong"] {
        fonts.families.insert(family(name), family_of(&["bold", "text", "signs", "more signs"]));
    }
    fonts.families.insert(family("icons"), family_of(&["more signs", "signs", "text"]));
    fonts
}

/// The theme's colours for everything the UI library draws itself.
pub fn paint(ctx: &egui::Context) {
    let day = theme::now_light();
    ctx.set_theme(if day { egui::Theme::Light } else { egui::Theme::Dark });
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if day { egui::SystemTheme::Light } else { egui::SystemTheme::Dark })); // the title bar too
    ctx.all_styles_mut(|s| {
        for (t, size) in [(TextStyle::Small, 12.5), (TextStyle::Body, 14.5), (TextStyle::Button, 14.5)] {
            s.text_styles.insert(t, FontId::new(size, FontFamily::Proportional));
        }
        s.text_styles.insert(TextStyle::Heading, display(26.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace));
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.menu_margin = Margin::same(6);
        s.animation_time = 0.0; // nothing slides or fades: no frames for that
        s.scroll_animation = egui::style::ScrollAnimation::none();
        // The scroll bar gets a lane of its own beside the content, never on top of it.
        // Its handle in the text colour, half seen, so it stands out in every theme.
        // A lane as wide as the bar is kept free (floating_allocated_width), so it never covers content.
        s.spacing.scroll = egui::style::ScrollStyle {
            floating: true,
            bar_width: 8.0,
            floating_width: 8.0,
            floating_allocated_width: 16.0,
            bar_outer_margin: 2.0,
            foreground_color: true,
            dormant_handle_opacity: 0.22,
            active_handle_opacity: 0.35,
            interact_handle_opacity: 0.55,
            dormant_background_opacity: 0.0,
            active_background_opacity: 0.0,
            interact_background_opacity: 0.0,
            ..egui::style::ScrollStyle::solid()
        };
        let v = &mut s.visuals;
        v.panel_fill = page();
        v.window_fill = card();
        v.extreme_bg_color = fields();
        v.faint_bg_color = page().lerp_to_gamma(card(), 0.5);
        v.weak_text_color = Some(faint());
        v.warn_fg_color = warn();
        v.error_fg_color = alert();
        v.window_stroke = Stroke::new(1.0, edge());
        v.selection.bg_fill = card().lerp_to_gamma(accent(), 0.3);
        v.selection.stroke = Stroke::new(1.0, bright()); // also the text of what is selected
        let w = &mut v.widgets;
        for x in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            x.corner_radius = CornerRadius::same(8);
            x.fg_stroke.color = ink();
            x.expansion = 0.0;
        }
        w.noninteractive.bg_stroke = Stroke::new(1.0, edge());
        for (x, c) in [(&mut w.inactive, card()), (&mut w.hovered, hover()), (&mut w.active, edge()), (&mut w.open, hover())] {
            x.bg_fill = c;
            x.weak_bg_fill = c;
            x.bg_stroke = Stroke::new(1.0, edge());
        }
    });
}

/// A centred reading column, so lines never run the whole width of a wide window.
pub fn column<R>(ui: &mut egui::Ui, width: f32, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let free = ui.available_rect_before_wrap();
    let w = width.min(free.width() - 48.0).max(200.0);
    let left = free.left() + (free.width() - w) / 2.0;
    let rect = egui::Rect::from_min_max(pos2(left, free.top()), pos2(left + w, free.bottom()));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), body).inner
}

/// A row of choices; the chosen one is filled.
pub fn tabs<T: PartialEq + Copy>(ui: &mut egui::Ui, now: &mut T, all: &[(T, &str)]) {
    for &(value, name) in all {
        let on = *now == value;
        let b = egui::Button::selectable(on, RichText::new(name).color(if on { on_accent() } else { ink() })).min_size(vec2(84.0, 30.0));
        if ui.add(if on { b.fill(accent()) } else { b }).clicked() {
            *now = value;
        }
    }
}

/// The name of a page, with the sign it has in the sidebar ("" = none).
pub fn title(ui: &mut egui::Ui, icon: &str, text: &str) {
    ui.add_space(26.0);
    ui.horizontal(|ui| {
        if !icon.is_empty() {
            ui.add(icon_label(icon, 22.0, accent()));
        }
        ui.add(egui::Label::new(RichText::new(text).heading()).wrap());
    });
    ui.add_space(6.0);
}

/// A group name above a set of rows.
pub fn group(ui: &mut egui::Ui, icon: &str, text: &str) {
    ui.add_space(20.0);
    ui.horizontal(|ui| {
        ui.add(icon_label(icon, 14.0, accent()));
        ui.label(RichText::new(text).font(strong(15.0)));
    });
    ui.add_space(2.0);
}

/// The fill of a row: between the page and a card.
pub fn soft() -> Color32 {
    page().lerp_to_gamma(card(), 0.55)
}

pub fn row(ui: &mut egui::Ui, name: &str, about: &str, control: impl FnOnce(&mut egui::Ui)) {
    icon_row(ui, "", name, about, control);
}

/// A row with one short line under its name and the rest behind an info sign beside it.
pub fn row_more(ui: &mut egui::Ui, name: &str, about: &str, more: &str, control: impl FnOnce(&mut egui::Ui)) {
    framed_row(ui, "", name, about, Some(more), control);
}

/// One line of a page: what it is and what it means on the left, its value or control on the right.
pub fn icon_row(ui: &mut egui::Ui, icon: &str, name: &str, about: &str, control: impl FnOnce(&mut egui::Ui)) {
    framed_row(ui, icon, name, about, None, control);
}

fn framed_row(ui: &mut egui::Ui, icon: &str, name: &str, about: &str, more: Option<&str>, control: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(soft()).corner_radius(10).inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            if !icon.is_empty() {
                ui.add(icon_label(icon, 17.0, faint()));
                ui.add_space(6.0);
            }
            let title = |ui: &mut egui::Ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(name).wrap());
                    if let Some(m) = more {
                        ui.add(icon_label(icon::INFO, 13.0, faint()).sense(Sense::hover())).on_hover_text(m);
                    }
                });
            };
            if about.is_empty() {
                title(ui);
            } else {
                let left = (ui.available_width() - 230.0).max(160.0);
                ui.vertical(|ui| {
                    ui.set_width(left);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    title(ui);
                    ui.add(egui::Label::new(RichText::new(about).size(13.5).color(faint())).wrap());
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
        });
    });
}

/// What a page says while it has nothing to show.
pub fn empty(ui: &mut egui::Ui, icon: &str, head: &str, about: &str) {
    ui.add_space(70.0);
    ui.vertical_centered(|ui| {
        ui.add(icon_label(icon, 40.0, card().lerp_to_gamma(accent(), 0.45)));
        ui.add_space(8.0);
        ui.label(RichText::new(head).font(strong(16.0)));
        ui.add(egui::Label::new(RichText::new(about).color(faint())).wrap());
    });
}

/// The one main action of a page or question.
pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).font(strong(14.5)).color(on_accent())).fill(accent()).stroke(Stroke::NONE)
}

/// Larger than this it is no button: a row of a long list, or a background.
const TILE: egui::Vec2 = vec2(420.0, 100.0);

/// What the pointer shows over the thing it is on. None = leave it as it is.
fn pointer_for(clicks: bool, enabled: bool, size: egui::Vec2, now: egui::CursorIcon) -> Option<egui::CursorIcon> {
    // Text fields, number fields and borders have chosen their own shape already.
    (clicks && size.y <= TILE.y && now == egui::CursorIcon::Default).then_some(if enabled { egui::CursorIcon::PointingHand } else { egui::CursorIcon::NotAllowed })
}

/// Lights up whatever can be clicked under the pointer and gives the pointer the fitting shape. One
/// place for every button, switch, entry and tile. Call it last, so it lies on top.
/// This widget lights up by itself: `hover_light` leaves it alone (call it while it is hovered).
pub fn own_light(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("own light"), Some(id)));
}

pub fn hover_light(ctx: &egui::Context) {
    let under: Vec<egui::Id> = ctx.interaction_snapshot(|s| s.hovered.iter().chain(s.contains_pointer.iter()).copied().collect());
    let area = |r: &Response| r.interact_rect.area();
    // The smallest one is what the user means: a button, not the card it is on.
    let Some(r) = under.into_iter().filter_map(|id| ctx.read_response(id)).filter(|r| r.sense.senses_click() && area(r) > 0.0).min_by(|a, b| area(a).total_cmp(&area(b))) else { return };
    let own = ctx.data_mut(|d| d.remove_temp::<Option<egui::Id>>(egui::Id::unique("own light"))).flatten();
    let now = ctx.output(|o| o.cursor_icon);
    if let Some(icon) = pointer_for(true, r.enabled(), r.rect.size(), now) {
        ctx.set_cursor_icon(icon);
    }
    let field = matches!(now, egui::CursorIcon::Text | egui::CursorIcon::VerticalText);
    if !r.enabled() || field || own == Some(r.id) || r.rect.width() > TILE.x || r.rect.height() > TILE.y {
        return;
    }
    let strong = if r.is_pointer_button_down_on() { 0.20 } else { 0.10 };
    let round = (r.rect.height() / 2.0).min(8.0) as u8;
    ctx.layer_painter(r.layer_id).with_clip_rect(r.interact_rect).rect_filled(r.rect, CornerRadius::same(round), ink().gamma_multiply(strong));
}

/// A button that ends or deletes something.
pub fn danger(text: &str) -> egui::Button<'static> {
    let red = alert();
    egui::Button::new(RichText::new(text.to_string()).color(red)).fill(card().lerp_to_gamma(red, 0.10)).stroke(Stroke::new(1.0, card().lerp_to_gamma(red, 0.45)))
}

/// A question laid out like a Windows dialog, as the thermal warning: the message beside a sign,
/// the buttons in a band below, the action first and Cancel last. Escape or a click outside cancels.
/// `yes` = (button, harmful); None = it cannot be done, only Close. Some(true) = do it,
/// Some(false) = cancelled, None = not answered yet.
pub fn confirm(ctx: &egui::Context, id: &str, head: &str, yes: Option<(&str, bool)>, body: impl FnOnce(&mut egui::Ui)) -> Option<bool> {
    let mut answer = None;
    let frame = egui::Frame::popup(&ctx.global_style()).fill(card()).inner_margin(Margin::ZERO).corner_radius(12);
    let m = egui::Modal::new(egui::Id::unique(("confirm", id))).frame(frame).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::Frame::new().inner_margin(Margin { left: 20, right: 24, top: 20, bottom: 18 }).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.add(icon_label(icon::WARNING, 28.0, if yes.is_some_and(|y| y.1) { alert() } else { warn() }));
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.label(RichText::new(head).font(strong(16.5)).color(bright()));
                    body(ui);
                });
            });
        });
        egui::Frame::new().fill(nav()).corner_radius(CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 }).inner_margin(Margin::symmetric(20, 12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Right to left: Cancel stands last.
                if ui.add(egui::Button::new(if yes.is_some() { "Cancel" } else { "Close" }).min_size(vec2(96.0, 30.0))).clicked() {
                    answer = Some(false);
                }
                if let Some((text, harmful)) = yes {
                    let b = if harmful { danger(text) } else { primary(text) };
                    if ui.add(b.min_size(vec2(96.0, 30.0))).clicked() {
                        answer = Some(true);
                    }
                }
            });
        });
    });
    if answer.is_none() && m.should_close() {
        answer = Some(false);
    }
    answer
}

pub fn icon_label(name: &str, size: f32, color: Color32) -> egui::Label {
    egui::Label::new(RichText::new(name).font(icons(size)).color(color)).selectable(false)
}

/// An on/off switch. `name` is what a screen reader says.
pub fn switch(ui: &mut egui::Ui, on: &mut bool, name: &str) -> Response {
    let (rect, mut r) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    if r.hovered() {
        own_light(ui.ctx(), r.id);
    }
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let enabled = ui.is_enabled();
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, *on, name));
    let t = ui.ctx().animate_bool_responsive(r.id, *on);
    let track = edge().lerp_to_gamma(accent(), t);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(11), if enabled { track } else { track.gamma_multiply(0.5) });
    if r.has_focus() || r.hovered() {
        p.rect_stroke(rect.expand(2.0), CornerRadius::same(13), Stroke::new(1.0, accent().gamma_multiply(0.6)), egui::StrokeKind::Outside);
    }
    p.circle_filled(pos2(egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t), rect.center().y), 7.5, ink().lerp_to_gamma(on_accent(), t));
    r
}

/// One entry of the sidebar: icon, name, and an optional short note on the right.
pub fn nav_item(ui: &mut egui::Ui, icon: &str, icon_color: Color32, name: &str, note: Option<(&str, Color32)>, selected: bool) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    if r.hovered() {
        own_light(ui.ctx(), r.id);
    }
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, name));
    let p = ui.painter().with_clip_rect(rect);
    if selected || r.hovered() || r.has_focus() {
        let day = theme::now_light();
        p.rect_filled(rect, CornerRadius::same(8), match (selected, day) {
            (true, true) => page(), // a light sheet on the darker sidebar
            (true, false) => hover(),
            (false, _) => card(),
        });
        if selected && day {
            p.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, edge()), egui::StrokeKind::Inside);
        }
        if selected {
            p.rect_filled(egui::Rect::from_min_size(rect.min + vec2(0.0, 8.0), vec2(3.0, rect.height() - 16.0)), CornerRadius::same(2), accent());
        }
    }
    let y = rect.center().y;
    p.text(pos2(rect.left() + 19.0, y), egui::Align2::CENTER_CENTER, icon, icons(15.0), icon_color);
    let mut right = rect.right() - 10.0;
    if let Some((text, color)) = note {
        right = p.text(pos2(right, y), egui::Align2::RIGHT_CENTER, text, FontId::proportional(12.5), color).left() - 8.0;
    }
    let mut job = LayoutJob::single_section(name.to_string(), TextFormat::simple(FontId::proportional(14.5), if selected { bright() } else { ink() }));
    job.wrap = egui::text::TextWrapping::truncate_at_width((right - rect.left() - 38.0).max(20.0));
    let g = p.layout_job(job);
    p.galley(pos2(rect.left() + 38.0, y - g.size().y / 2.0), g, ink());
    r
}

/// The end of a long path, which is the part that tells folders apart.
pub fn short_path(path: &str, max: usize) -> String {
    let n = path.chars().count();
    if n <= max { path.to_string() } else { std::iter::once('…').chain(path.chars().skip(n - max + 1)).collect() }
}

/// "5 min ago" for a transcript's UTC time, so no time zone is needed. None if it is not one.
pub fn ago(iso: &str, now_unix: u64) -> Option<String> {
    if !iso.ends_with('Z') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let days = nocturnal_core::util::days_from_civil(y, m, d);
    let secs = i64::try_from(now_unix).ok()? - (days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?);
    Some(age(u64::try_from(secs).unwrap_or(0)))
}

pub fn age(secs: u64) -> String {
    match secs {
        ..=59 => "now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

/// The bold and `code` parts of one line. A mark without its partner is ordinary text.
fn inline(line: &str, font: FontId) -> LayoutJob {
    let mut job = LayoutJob::default();
    let plain = TextFormat { line_height: Some(font.size * 1.5), ..TextFormat::simple(font.clone(), ink()) };
    let bold = TextFormat { font_id: strong(font.size), color: bright(), ..plain.clone() };
    let code = TextFormat { font_id: FontId::monospace(font.size - 1.5), color: accent(), background: card(), ..plain.clone() };
    let mut rest = line;
    while !rest.is_empty() {
        let next = [("`", &code), ("**", &bold)]
            .into_iter()
            .filter_map(|(mark, f)| {
                let a = rest.find(mark)?;
                let inner = &rest[a + mark.len()..];
                let len = inner.find(mark).filter(|l| *l > 0)?;
                Some((a, mark.len(), &inner[..len], f))
            })
            .min_by_key(|m| m.0);
        let Some((a, m, inner, f)) = next else { break };
        job.append(&rest[..a], 0.0, plain.clone());
        job.append(inner, 0.0, f.clone());
        rest = &rest[a + 2 * m + inner.len()..];
    }
    job.append(rest, 0.0, plain);
    job
}

/// An agent's reply: headings, lists, bold, `code` and code blocks. Links stay plain text, so
/// nothing an agent writes can be clicked open.
pub fn markdown(ui: &mut egui::Ui, text: &str) {
    let body = FontId::proportional(14.5);
    let mut block: Option<String> = None;
    let code_block = |ui: &mut egui::Ui, code: &str| {
        egui::Frame::new().fill(fields()).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(code.trim_end()).monospace()).wrap());
        });
    };
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("```") {
            match block.take() {
                Some(code) => code_block(ui, &code),
                None => block = Some(String::new()),
            }
        } else if let Some(code) = &mut block {
            code.push_str(line);
            code.push('\n');
        } else if t.is_empty() {
            ui.add_space(4.0);
        } else if let Some(h) = t.strip_prefix('#') {
            ui.add_space(4.0);
            ui.label(inline(h.trim_start_matches('#').trim(), strong(16.5)));
        } else if t.starts_with('|') {
            ui.monospace(t);
        } else if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            ui.horizontal_top(|ui| {
                ui.add_space(6.0 + (line.len() - t.len()) as f32 * 5.0);
                ui.label(inline("•", body.clone()));
                ui.vertical(|ui| ui.label(inline(item, body.clone())));
            });
        } else {
            ui.label(inline(t, body.clone()));
        }
    }
    if let Some(code) = block {
        code_block(ui, &code); // still being written, or never closed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_fits_what_it_is_on() {
        use egui::CursorIcon::{Default, NotAllowed, PointingHand, Text};
        let button = vec2(90.0, 30.0);
        assert_eq!(pointer_for(true, true, button, Default), Some(PointingHand));
        assert_eq!(pointer_for(true, false, button, Default), Some(NotAllowed));
        assert_eq!(pointer_for(true, true, button, Text), None, "a text field keeps its own");
        assert_eq!(pointer_for(true, true, vec2(848.0, 26.0), Default), Some(PointingHand), "rows can be clicked too");
        assert_eq!(pointer_for(true, true, vec2(848.0, 600.0), Default), None, "not a background");
        assert_eq!(pointer_for(false, true, button, Default), None);
    }

    /// A sign no font has shows as an empty box.
    #[test]
    #[cfg(target_os = "linux")]
    fn every_sign_is_in_the_shipped_fonts() {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        ctx.fonts_mut(|f| {
            for sign in icon::ALL {
                assert!(f.has_glyphs(&icons(15.0), sign), "{sign}");
            }
            let text = "ğüşöçıİ é ñ ß Ω Ж ▲ ▼ ● … • °C ⓘ";
            assert!(f.has_glyphs(&FontId::proportional(14.0), text) && f.has_glyphs(&strong(14.0), text));
        });
    }

    #[test]
    fn times_read_as_ages_and_paths_keep_their_end() {
        // 2026-12-12T08:45:03Z is 1797065103.
        assert_eq!(nocturnal_core::util::iso_utc(1_797_065_103), "2026-12-12T08:45:03Z");
        let at = |plus: u64| ago("2026-12-12T08:45:03.120Z", 1_797_065_103 + plus);
        assert_eq!((at(5).as_deref(), at(300).as_deref(), at(7200).as_deref(), at(200_000).as_deref()), (Some("now"), Some("5 min ago"), Some("2 h ago"), Some("2 d ago")));
        assert_eq!(ago("2024-03-01T00:00:00Z", 1_709_164_800).as_deref(), Some("now"), "the day after 29 February is later, never a panic");
        assert_eq!(ago("yesterday", 0), None);
        assert_eq!(short_path("C:\\çok\\uzun", 6), "…\\uzun");
        assert_eq!(short_path("C:\\a", 6), "C:\\a");
    }

    #[test]
    fn marks_become_formatting_and_unpaired_marks_stay_visible() {
        let text = |s: &str| inline(s, FontId::proportional(14.0)).text;
        assert_eq!(text("**Done.** Run `cargo test` now"), "Done. Run cargo test now");
        assert_eq!(text("2 ** 3 and a ` mark"), "2 ** 3 and a ` mark");
        assert_eq!(text("`a**b**`"), "a**b**", "marks inside code are code");
        assert_eq!(text("çok **iyi**"), "çok iyi");
    }
}
