//! Colors, fonts and the small pieces the bar is made of. Light and dark
//! follow the system.

use eframe::egui::{
    self, Align, Button, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, Response, RichText, Role,
    Sense, Stroke, TextStyle, Theme, Ui, Vec2, WidgetInfo, pos2, vec2,
};

pub const ACCENT: Color32 = Color32::from_rgb(0x25, 0x63, 0xeb);

pub fn apply(ctx: &egui::Context) {
    #[cfg(windows)]
    if let Ok(font) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
        ctx.add_font(FontInsert::new(
            "segoe",
            egui::FontData::from_owned(font),
            vec![InsertFontFamily {
                family: egui::FontFamily::Proportional,
                priority: FontPriority::Highest,
            }],
        ));
    }
    for theme in [Theme::Dark, Theme::Light] {
        ctx.style_mut_of(theme, |s| {
            s.text_styles.insert(TextStyle::Body, FontId::proportional(14.5));
            s.text_styles.insert(TextStyle::Button, FontId::proportional(14.5));
            s.text_styles.insert(TextStyle::Small, FontId::proportional(12.5));
            s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
            s.spacing.item_spacing = vec2(8.0, 8.0);
            s.spacing.button_padding = vec2(12.0, 6.0);
            s.spacing.interact_size.y = 30.0;
            let dark = theme == Theme::Dark;
            let v = &mut s.visuals;
            for w in [
                &mut v.widgets.noninteractive,
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.open,
            ] {
                w.corner_radius = CornerRadius::same(8);
                w.expansion = 0.0;
            }
            v.menu_corner_radius = CornerRadius::same(10);
            v.selection.bg_fill = ACCENT;
            v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
            let gray = |d: u8, l: u8| Color32::from_gray(if dark { d } else { l });
            v.override_text_color = Some(gray(0xee, 0x1a));
            v.weak_text_color = Some(gray(0xa4, 0x5c));
            v.extreme_bg_color = gray(0x14, 0xf2); // text fields
            v.window_fill = surface(dark);
            v.widgets.inactive.weak_bg_fill = gray(0x32, 0xea);
            v.widgets.inactive.bg_fill = gray(0x32, 0xdd);
            v.widgets.hovered.weak_bg_fill = gray(0x3e, 0xde);
            v.widgets.hovered.bg_stroke = Stroke::NONE;
        });
    }
}

fn surface(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0x1c, 0x1d, 0x21)
    } else {
        Color32::from_rgb(0xfc, 0xfc, 0xfd)
    }
}

pub struct Tones {
    pub line: Color32,
    pub good: Color32,
    pub bad: Color32,
    pub accent: Color32,
    pub warm: Color32,
}

pub fn tones(ui: &Ui) -> Tones {
    if ui.visuals().dark_mode {
        Tones {
            line: Color32::from_gray(0x38),
            good: Color32::from_rgb(0x4a, 0xde, 0x80),
            bad: Color32::from_rgb(0xff, 0x8a, 0x7a),
            accent: Color32::from_rgb(0x8f, 0xb1, 0xff),
            warm: Color32::from_rgb(0xfb, 0x92, 0x3c),
        }
    } else {
        Tones {
            line: Color32::from_gray(0xdc),
            good: Color32::from_rgb(0x15, 0x80, 0x3d),
            bad: Color32::from_rgb(0xb9, 0x1c, 0x1c),
            accent: ACCENT,
            warm: Color32::from_rgb(0xc2, 0x41, 0x0c),
        }
    }
}

/// The bar itself. It fills the window: on Windows the system draws its edge,
/// round corners and shadow (`round_window`), elsewhere it draws its own.
pub fn window(ui: &Ui) -> Frame {
    let frame = Frame::new()
        .fill(surface(ui.visuals().dark_mode))
        .inner_margin(Margin::symmetric(14, 10));
    if cfg!(windows) {
        return frame;
    }
    frame
        .stroke(Stroke::new(1.0, tones(ui).line))
        .corner_radius(CornerRadius::same(16))
}

/// Windows 11: round corners for a window without a title bar. Windows 10
/// keeps them square.
#[cfg(windows)]
pub fn round_window() {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::EnumThreadWindows;
    use windows::core::BOOL;

    unsafe extern "system" fn round(window: HWND, _: LPARAM) -> BOOL {
        let wanted = DWMWCP_ROUND;
        // SAFETY: the pointer and size describe `wanted`. Other windows of
        // this thread have no frame, so nothing changes for them.
        let _ = unsafe {
            DwmSetWindowAttribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const wanted).cast(),
                size_of_val(&wanted) as u32,
            )
        };
        true.into()
    }
    // SAFETY: the callback lives as long as the program.
    let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(round), LPARAM(0)) };
}

#[cfg(not(windows))]
pub fn round_window() {}

/// Windows: a window that clicks pass through is a layered one, and shows
/// nothing until its opacity is set.
#[cfg(windows)]
pub fn show_layered() {
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumThreadWindows, GWL_EXSTYLE, GetWindowLongW, LWA_ALPHA, SetLayeredWindowAttributes, WS_EX_LAYERED,
    };
    use windows::core::BOOL;

    unsafe extern "system" fn show(window: HWND, _: LPARAM) -> BOOL {
        // SAFETY: plain calls on a window of this thread.
        unsafe {
            if GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0 {
                let _ = SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA);
            }
        }
        true.into()
    }
    // SAFETY: the callback lives as long as the program.
    let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(show), LPARAM(0)) };
}

#[cfg(not(windows))]
pub fn show_layered() {}

pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, tones(ui).line));
}

pub fn logo(ui: &Ui, rect: Rect) {
    let box_ = Rect::from_center_size(rect.center(), Vec2::splat(26.0));
    ui.painter().rect_filled(box_, CornerRadius::same(7), ACCENT);
    let at = |x: f32, y: f32| box_.min + vec2(x, y) * (26.0 / 256.0);
    // The arrow in two halves: each one is convex.
    for side in [48.0, -48.0] {
        let tip = [at(128.0, 52.0), at(128.0 + side, 140.0), at(128.0, 129.0)];
        let stem = [at(128.0, 129.0), at(128.0 + side / 4.0, 132.0), at(128.0, 204.0)];
        for shape in [tip, stem] {
            let shape = egui::Shape::convex_polygon(shape.to_vec(), Color32::WHITE, Stroke::NONE);
            ui.painter().add(shape);
        }
    }
}

pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

/// Something goes on. A few pictures a second are enough for it: a live task
/// takes minutes, and the model may need the same graphics card.
pub fn spinner(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
    let turn = ui.input(|i| i.time) as f32 * 4.0;
    let arc = (0..=14).map(|i| turn + i as f32 * 0.32);
    let arc = arc.map(|a| rect.center() + 7.0 * vec2(a.cos(), a.sin())).collect();
    ui.painter().line(arc, Stroke::new(2.0, color));
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(66));
}

/// Sound levels from 0 to 1 as bars, the newest on the right.
pub fn wave(ui: &mut Ui, levels: &[f32]) {
    let (rect, _) = ui.allocate_exact_size(vec2(150.0, 28.0), Sense::hover());
    let mut x = rect.right() - 2.0;
    for level in levels.iter().rev() {
        let half = 1.5 + level.clamp(0.0, 1.0) * 11.0;
        let bar = Rect::from_center_size(pos2(x, rect.center().y), vec2(3.0, 2.0 * half));
        ui.painter().rect_filled(bar, CornerRadius::same(2), tones(ui).accent);
        x -= 5.3;
    }
}

// ----------------------------------------------------------------- buttons

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Microphone,
    Send,
    Stop,
    Check,
    Settings,
    Clear,
    Close,
}

/// A round button with a drawn icon. `name` is for screen readers.
pub fn icon_button(ui: &mut Ui, glyph: Glyph, name: &str, enabled: bool, filled: bool) -> Response {
    let large = matches!(glyph, Glyph::Microphone) || filled;
    let size = if large { 36.0 } else { 30.0 };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(size), sense);
    r.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
    let visuals = ui.visuals();
    let (back, ink) = match (enabled, filled) {
        (true, true) => {
            let color = if glyph == Glyph::Stop { tones(ui).bad } else { ACCENT };
            let ink = if glyph == Glyph::Stop && visuals.dark_mode {
                Color32::BLACK
            } else {
                Color32::WHITE
            };
            (if r.hovered() { color.gamma_multiply(0.85) } else { color }, ink)
        }
        (false, true) => (visuals.widgets.inactive.weak_bg_fill, visuals.weak_text_color()),
        (_, false) if enabled && r.hovered() => (visuals.widgets.hovered.weak_bg_fill, visuals.text_color()),
        (_, false) => (Color32::TRANSPARENT, visuals.weak_text_color()),
    };
    let p = ui.painter();
    p.circle_filled(rect.center(), size / 2.0, back);
    if r.has_focus() {
        p.circle_stroke(rect.center(), size / 2.0 - 1.0, Stroke::new(1.5, tones(ui).accent));
    }
    draw(p, glyph, rect.center(), ink);
    r
}

/// Each icon is drawn in a box of 18 around `c`.
fn draw(p: &egui::Painter, glyph: Glyph, c: Pos2, ink: Color32) {
    let line = Stroke::new(1.8, ink);
    let at = |x: f32, y: f32| c + vec2(x, y);
    match glyph {
        Glyph::Microphone => {
            let body = Rect::from_center_size(at(0.0, -3.0), vec2(6.5, 11.5));
            p.rect_filled(body, CornerRadius::same(3), ink);
            let arc: Vec<Pos2> = (0..=12)
                .map(|i| std::f32::consts::PI * i as f32 / 12.0)
                .map(|a| at(6.5 * a.cos(), -1.5 + 6.5 * a.sin()))
                .collect();
            p.line(arc, line);
            p.line_segment([at(0.0, 5.0), at(0.0, 8.5)], line);
        }
        Glyph::Send => {
            p.line_segment([at(0.0, 7.0), at(0.0, -6.5)], Stroke::new(2.2, ink));
            p.line(
                vec![at(-5.5, -1.2), at(0.0, -6.7), at(5.5, -1.2)],
                Stroke::new(2.2, ink),
            );
        }
        Glyph::Stop => {
            p.rect_filled(Rect::from_center_size(c, Vec2::splat(11.0)), CornerRadius::same(2), ink);
        }
        Glyph::Check => {
            p.line(vec![at(-6.0, 0.5), at(-1.8, 4.7), at(6.2, -4.2)], Stroke::new(2.2, ink));
        }
        Glyph::Settings => {
            for (y, knob) in [(-4.5, 3.0), (4.5, -3.0)] {
                p.line_segment([at(-7.5, y), at(7.5, y)], line);
                p.circle_filled(at(knob, y), 3.0, ink);
            }
        }
        Glyph::Clear => {
            p.line_segment([at(-6.5, -4.5), at(6.5, -4.5)], line);
            p.line_segment([at(-2.0, -7.0), at(2.0, -7.0)], line);
            p.line(vec![at(-5.0, -4.5), at(-4.0, 7.0), at(4.0, 7.0), at(5.0, -4.5)], line);
        }
        Glyph::Close => {
            p.line_segment([at(-4.5, -4.5), at(4.5, 4.5)], line);
            p.line_segment([at(-4.5, 4.5), at(4.5, -4.5)], line);
        }
    }
}

pub fn primary(text: impl Into<String>) -> Button<'static> {
    Button::new(RichText::new(text.into()).color(Color32::WHITE).strong())
        .fill(ACCENT)
        .min_size(vec2(84.0, 32.0))
}

pub fn outlined(text: &str) -> Button<'_> {
    Button::new(text).min_size(vec2(0.0, 32.0))
}

/// Two words of which one is on: `value` is true for the second.
pub fn switch(ui: &mut Ui, value: &mut bool, off: &str, on: &str) {
    let track = ui.visuals().extreme_bg_color;
    Frame::new()
        .fill(track)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding = vec2(10.0, 3.0);
            ui.spacing_mut().interact_size.y = 24.0;
            for (this, name) in [(false, off), (true, on)] {
                ui.selectable_value(value, this, RichText::new(name).small());
            }
        });
}

// ---------------------------------------------------------------- settings

pub fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(15.5).strong());
}

pub fn hint(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().weak());
}

/// A name on the left and its control on the right.
pub fn row(ui: &mut Ui, name: &str, control: impl FnOnce(&mut Ui) -> Response) {
    ui.horizontal(|ui| {
        let label = ui.label(name);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            control(ui).labelled_by(label.id);
        });
    });
}

pub fn choice<T: PartialEq + Clone>(
    ui: &mut Ui,
    name: &str,
    value: &mut T,
    options: &[(T, &str)],
    other: impl Fn(&T) -> String,
) {
    let shown = options.iter().find(|(v, _)| v == value);
    let shown = shown.map_or_else(|| other(value), |(_, text)| text.to_string());
    row(ui, name, |ui| {
        egui::ComboBox::from_id_salt(name)
            .selected_text(shown)
            .width(190.0)
            .show_ui(ui, |ui| {
                for (v, text) in options {
                    ui.selectable_value(value, v.clone(), *text);
                }
            })
            .response
    });
}
