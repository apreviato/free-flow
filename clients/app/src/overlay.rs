//! What FreeFlow draws on the screen: outlines, arrows, numbered steps, notes,
//! a ring where it clicks, and light along the edges while a task runs.
//!
//! The drawings are in a see-through window over the whole screen that takes
//! no clicks and no focus. It is a process of its own (`freeflow-app
//! --overlay`), started with the first drawing or the light: the bar can be hidden or busy
//! meanwhile, and nothing of it stays when the drawings are gone.

use std::io::{BufRead, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Shape as Paint, Stroke, StrokeKind, Ui, Vec2,
    ViewportCommand, pos2, vec2,
};
use freeflow_protocol::mark::{Mark, Shape};

use crate::theme;

/// The drawings of one task, shown by a process of their own.
#[derive(Default)]
pub struct Board {
    /// The screen to draw on; none where the desktop cannot show drawings.
    screen: Option<Mark>,
    process: Option<(Child, Option<ChildStdin>)>,
    /// Light the edges of the screen until the task ends.
    glow: bool,
}

impl Board {
    pub fn show(&mut self, mark: Mark) {
        if matches!(mark.shape, Shape::Screen { .. }) {
            self.screen = Some(mark.clone());
            if self.glow && self.process.is_none() {
                self.process = start(true);
            }
            return self.send(&mark);
        }
        let Some(screen) = self.screen.clone() else { return };
        if self.process.is_none() {
            if matches!(mark.shape, Shape::Clear | Shape::Erase { .. }) {
                return;
            }
            self.process = start(false);
            self.send(&screen);
        }
        self.send(&mark);
    }

    /// What the model says, where the user is looking.
    pub fn caption(&mut self, text: &str) {
        self.show(Mark {
            text: text.into(),
            id: "caption".into(),
            ..Shape::Card { at: None }.into()
        });
    }

    fn send(&mut self, mark: &Mark) {
        if let Some((_, Some(input))) = &mut self.process
            && let Ok(line) = serde_json::to_string(mark)
        {
            let _ = writeln!(input, "{line}").and_then(|()| input.flush());
        }
    }

    /// The task ended: what is on the screen may still be read, then it goes.
    pub fn finish(&mut self) {
        if let Some((_, input)) = &mut self.process {
            *input = None;
        }
    }

    /// A new task begins on a clean screen.
    pub fn reset(&mut self, glow: bool) {
        self.glow = glow;
        if let Some((mut child, _)) = self.process.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.screen = None;
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        self.reset(false);
    }
}

fn start(glow: bool) -> Option<(Child, Option<ChildStdin>)> {
    let mut child = Command::new(std::env::current_exe().ok()?)
        .arg("--overlay")
        .args(glow.then_some("--glow"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let input = child.stdin.take();
    Some((child, input))
}

// ------------------------------------------------------------- the window

/// More than this at once is clutter: the oldest one goes.
const MOST: usize = 24;
/// Seconds.
const STAYS: f32 = 6.0;
const FADES_IN: f32 = 0.12;
const FADES_OUT: f32 = 0.35;
/// The ring around a click.
const CLICK: f32 = 1.4;
const ORANGE: Color32 = Color32::from_rgb(0xff, 0x8a, 0x1f);
const PAPER: Color32 = Color32::from_rgba_premultiplied(0x12, 0x13, 0x16, 0xeb);

struct Drawn {
    mark: Mark,
    since: Instant,
    /// Seconds until it starts to fade.
    stays: f32,
}

/// Show the drawings that arrive on standard input, until it closes and the
/// last one is gone. `glow`: light along the edges until then. `seen`: let them
/// into screenshots on Windows too.
pub fn run(glow: bool, seen: bool) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FreeFlow drawings")
            .with_app_id("freeflow-drawings")
            .with_inner_size([64.0, 64.0])
            .with_clamp_size_to_monitor_size(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_active(false)
            .with_always_on_top()
            .with_mouse_passthrough(true)
            .with_override_redirect(true)
            .with_drag_and_drop(false)
            .with_taskbar(false),
        ..Default::default()
    };
    eframe::run_native(
        "FreeFlow drawings",
        options,
        Box::new(move |cc| Ok(Box::new(Overlay::new(&cc.egui_ctx, glow, seen)))),
    )
    .map_err(|e| e.to_string())
}

struct Overlay {
    /// None: the input closed.
    input: Receiver<Option<Mark>>,
    drawn: Vec<Drawn>,
    /// `[x, y, w, h]` in pixels of the desktop.
    screen: [f32; 4],
    closing: bool,
    glow: Option<Glow>,
}

impl Overlay {
    fn new(ctx: &egui::Context, glow: bool, seen: bool) -> Overlay {
        theme::apply(ctx);
        ctx.send_viewport_cmd(ViewportCommand::ContentProtected(!seen));
        let (tx, input) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if let Ok(mark) = serde_json::from_str(&line) {
                    let _ = tx.send(Some(mark));
                    ctx.request_repaint();
                }
            }
            let _ = tx.send(None);
            ctx.request_repaint();
        });
        Overlay {
            input,
            drawn: Vec::new(),
            screen: [0.0; 4],
            closing: false,
            glow: glow.then(Glow::default),
        }
    }

    fn add(&mut self, mark: Mark) {
        match &mark.shape {
            Shape::Screen { rect } => self.screen = rect.map(|v| v as f32),
            Shape::Clear => self.drawn.clear(),
            Shape::Erase { rect: None } => self.drawn.retain(|d| d.mark.id != mark.id),
            Shape::Erase { rect: Some(r) } => {
                let gone = rect(*r);
                self.drawn.retain(|d| !around(&d.mark.shape).intersects(gone));
            }
            _ => {
                if !mark.id.is_empty() {
                    self.drawn.retain(|d| d.mark.id != mark.id);
                }
                if self.drawn.len() >= MOST {
                    let oldest = self.drawn.iter().position(|d| !d.mark.keep).unwrap_or(0);
                    self.drawn.remove(oldest);
                }
                self.drawn.push(Drawn {
                    stays: stays(&mark),
                    since: Instant::now(),
                    mark,
                });
            }
        }
    }

    /// Cover the screen. Sizes are asked for in points but must come out in
    /// its pixels, whatever scale the window started with.
    fn cover(&self, ctx: &egui::Context) {
        let [x, y, w, mut h] = self.screen;
        if w <= 0.0 {
            return;
        }
        if cfg!(windows) {
            h -= 1.0; // an exact fit counts as a full-screen game, and hides what is below
        }
        let (scale, now) = ctx.input(|i| (i.pixels_per_point, i.viewport().outer_rect));
        let wanted = Rect::from_min_size(pos2(x, y), vec2(w, h)) / scale;
        let there =
            now.is_some_and(|n| (n.min - wanted.min).length() < 1.0 && (n.size() - wanted.size()).length() < 1.0);
        if !there {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(wanted.min));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(wanted.size()));
            theme::show_layered();
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
}

/// Long enough to read it.
fn stays(mark: &Mark) -> f32 {
    match mark.shape {
        Shape::Click { .. } => CLICK,
        _ if mark.keep => f32::INFINITY,
        _ => to_read(mark),
    }
}

fn to_read(mark: &Mark) -> f32 {
    (STAYS + mark.text.chars().count() as f32 / 18.0).min(60.0)
}

fn rect([x, y, w, h]: [f64; 4]) -> Rect {
    Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32))
}

/// The place a drawing is at, in pixels.
fn around(shape: &Shape) -> Rect {
    let point = |p: &[f64; 2]| pos2(p[0] as f32, p[1] as f32);
    match shape {
        Shape::Box { rect: r } | Shape::Ellipse { rect: r } => rect(*r),
        Shape::Path { points, .. } => Rect::from_points(&points.iter().map(point).collect::<Vec<_>>()),
        Shape::Step { at, .. } | Shape::Label { at } | Shape::Click { at } | Shape::Card { at: Some(at) } => {
            Rect::from_center_size(point(at), Vec2::splat(24.0))
        }
        _ => Rect::NOTHING,
    }
}

impl eframe::App for Overlay {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(mark) = self.input.try_recv() {
            match mark {
                Some(mark) => self.add(mark),
                None => {
                    // Nobody is left to erase what was to stay.
                    self.closing = true;
                    if let Some(glow) = &mut self.glow {
                        glow.ends = Some(Instant::now());
                    }
                    for d in &mut self.drawn {
                        d.stays = d.stays.min(d.since.elapsed().as_secs_f32() + to_read(&d.mark));
                    }
                }
            }
        }
        self.drawn
            .retain(|d| d.since.elapsed().as_secs_f32() < d.stays + FADES_OUT);
        self.glow.take_if(|g| g.ends.is_some_and(|t| t.elapsed() > GLOW_FADES));
        if self.closing && self.drawn.is_empty() && self.glow.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        self.cover(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let pen = Pen {
            painter: ui.painter().clone(),
            origin: pos2(self.screen[0], self.screen[1]),
            scale: ui.ctx().pixels_per_point(),
            screen: ui.max_rect().shrink(8.0),
        };
        if let Some(glow) = &mut self.glow
            && self.screen[2] > 0.0
        {
            glow.paint(ui.painter(), ui.max_rect());
            ui.ctx().request_repaint_after(GLOW_FRAME);
        }
        for d in &self.drawn {
            let age = d.since.elapsed().as_secs_f32();
            let alpha = (age / FADES_IN).min(1.0) * ((d.stays + FADES_OUT - age) / FADES_OUT).clamp(0.0, 1.0);
            pen.draw(&d.mark, alpha, age);
            if age < FADES_IN || age > d.stays || matches!(d.mark.shape, Shape::Click { .. }) {
                ui.ctx().request_repaint();
            } else if d.stays.is_finite() {
                ui.ctx().request_repaint_after(Duration::from_secs_f32(d.stays - age));
            }
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
}

// -------------------------------------------------------------- the light

const GLOW_FADES: Duration = Duration::from_millis(600);
/// Thirty pictures a second: smooth, and little work next to a local model.
const GLOW_FRAME: Duration = Duration::from_millis(33);
/// How far the light reaches into the screen, in points.
const REACH: f32 = 46.0;
/// The colors along the edges; the last one runs into the first.
const LIGHT: [[f32; 3]; 5] = [
    [99.0, 102.0, 241.0],
    [168.0, 85.0, 247.0],
    [244.0, 114.0, 182.0],
    [56.0, 189.0, 248.0],
    [45.0, 212.0, 191.0],
];
/// How strong it is, from the edge (0) to its reach (1): a fine bright line,
/// then a soft fall.
const FALL: [(f32, f32); 7] = [
    (0.0, 1.0),
    (0.06, 0.95),
    (0.11, 0.55),
    (0.25, 0.34),
    (0.45, 0.17),
    (0.7, 0.06),
    (1.0, 0.0),
];

/// Light that flows along the edges of the screen while FreeFlow works.
#[derive(Default)]
struct Glow {
    starts: Option<Instant>,
    ends: Option<Instant>,
}

impl Glow {
    fn paint(&mut self, painter: &Painter, screen: Rect) {
        let t = self.starts.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
        let fades = GLOW_FADES.as_secs_f32();
        let out = self.ends.map_or(0.0, |e| e.elapsed().as_secs_f32() / fades);
        let seen = smooth(t / fades) * (1.0 - smooth(out));
        painter.add(Paint::mesh(light(screen, t, seen)));
    }
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The color at `place`, a turn around the screen being 1.
fn light_at(place: f32, strength: f32) -> Color32 {
    let at = place.rem_euclid(1.0) * LIGHT.len() as f32;
    let (a, b) = (LIGHT[at as usize % LIGHT.len()], LIGHT[(at as usize + 1) % LIGHT.len()]);
    let part = smooth(at.fract());
    let [r, g, b] = [0, 1, 2].map(|i| (a[i] + (b[i] - a[i]) * part) as u8);
    Color32::from_rgb(r, g, b).gamma_multiply(strength)
}

/// Rings of points around the screen, from its edge inwards, joined to bands.
fn light(screen: Rect, t: f32, seen: f32) -> egui::Mesh {
    use std::f32::consts::{FRAC_PI_2, TAU};
    const SIDE: usize = 40;
    const CORNER: usize = 10;
    let reach = REACH * (1.0 + 0.12 * (t * 1.6).sin());
    let round = reach + 26.0; // the corners of its inner edge are round
    let inner = screen.shrink(round);
    let corners = [
        inner.right_top(),
        inner.right_bottom(),
        inner.left_bottom(),
        inner.left_top(),
    ];
    // Each point: on the edge, and as far in as the light reaches.
    let mut around: Vec<(Pos2, Pos2)> = Vec::new();
    for (i, center) in corners.into_iter().enumerate() {
        let start = i as f32 * FRAC_PI_2 - FRAC_PI_2;
        for step in 0..=CORNER {
            let way = Vec2::angled(start + FRAC_PI_2 * step as f32 / CORNER as f32);
            let edge = center + way * (round / way.x.abs().max(way.y.abs()));
            around.push((edge, center + way * (round - reach)));
        }
        let way = Vec2::angled(start + FRAC_PI_2);
        let next = corners[(i + 1) % 4];
        for step in 1..SIDE {
            let at = center + (next - center) * (step as f32 / SIDE as f32);
            around.push((at + way * round, at + way * (round - reach)));
        }
    }
    let length: f32 = around.windows(2).map(|w| (w[1].0 - w[0].0).length()).sum();
    let mut mesh = egui::Mesh::default();
    let (mut gone, mut before) = (0.0, around[0].0);
    let rows = FALL.len() as u32;
    for (edge, deep) in around.iter().chain(&around[..1]) {
        gone += (*edge - before).length();
        before = *edge;
        let place = gone / length;
        // Two bright spots travel around against the colors.
        let wave = (1.0 + (TAU * (2.0 * place - 0.16 * t)).cos()) / 2.0;
        let strength = seen * (0.5 + 0.5 * wave * wave);
        let base = mesh.vertices.len() as u32;
        for (depth, fall) in FALL {
            mesh.colored_vertex(edge.lerp(*deep, depth), light_at(place + 0.05 * t, fall * strength));
        }
        if base > 0 {
            for k in 0..rows - 1 {
                let (a, b) = (base - rows + k, base + k);
                mesh.add_triangle(a, a + 1, b);
                mesh.add_triangle(b, a + 1, b + 1);
            }
        }
    }
    mesh
}

fn color(name: &str) -> Color32 {
    let rgb = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    if let Some(hex) = name.strip_prefix('#')
        && let Ok(v) = u32::from_str_radix(hex, 16)
    {
        return match hex.len() {
            8 => rgb(v >> 8).gamma_multiply((v & 0xff) as f32 / 255.0),
            _ => rgb(v),
        };
    }
    match name {
        "red" => rgb(0xff453a),
        "yellow" => rgb(0xffd60a),
        "green" => rgb(0x32d74b),
        "mint" => rgb(0x63e6e2),
        "teal" => rgb(0x40c8e0),
        "cyan" => rgb(0x64d2ff),
        "blue" => rgb(0x3b82f6),
        "indigo" => rgb(0x6f6cf0),
        "purple" => rgb(0xbf5af2),
        "pink" => rgb(0xff4f79),
        "brown" => rgb(0xac8e68),
        "gray" => rgb(0x98989d),
        "white" => rgb(0xffffff),
        "black" => rgb(0x101114),
        _ => ORANGE,
    }
}

/// The lines of a little Markdown as they read, and which ones are headings.
fn lines(text: &str) -> impl Iterator<Item = (bool, String)> {
    text.lines().map(|line| {
        let words = line.trim_start_matches('#');
        let heading = words.len() < line.len();
        let words = words.trim_start().replace("**", "").replace('`', "");
        match words.strip_prefix("- ").or_else(|| words.strip_prefix("* ")) {
            Some(item) => (heading, format!("•  {item}")),
            None => (heading, words),
        }
    })
}

/// The same without its looks.
pub fn plain(text: &str) -> String {
    lines(text).map(|(_, line)| line).collect::<Vec<_>>().join("\n")
}

fn card_text(text: &str, size: f32, alpha: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    for (i, (heading, line)) in lines(text).enumerate() {
        let format = TextFormat {
            font_id: FontId::proportional(if heading { size + 3.0 } else { size }),
            color: Color32::WHITE.gamma_multiply(alpha),
            line_height: Some(size * 1.45),
            ..Default::default()
        };
        let gap = if i == 0 { "" } else { "\n" };
        job.append(&format!("{gap}{line}"), 0.0, format);
    }
    job
}

struct Pen {
    painter: Painter,
    origin: Pos2,
    scale: f32,
    /// Text stays inside.
    screen: Rect,
}

impl Pen {
    fn at(&self, p: &[f64; 2]) -> Pos2 {
        ((pos2(p[0] as f32, p[1] as f32) - self.origin) / self.scale).to_pos2()
    }

    fn rect(&self, r: &[f64; 4]) -> Rect {
        Rect::from_min_size(self.at(&[r[0], r[1]]), vec2(r[2] as f32, r[3] as f32) / self.scale)
    }

    fn draw(&self, mark: &Mark, alpha: f32, age: f32) {
        let tint = color(&mark.color).gamma_multiply(alpha);
        let width = mark.width.unwrap_or(3.0) as f32;
        // A dark edge first, so it shows on any background.
        let dark = Color32::from_black_alpha((70.0 * alpha) as u8);
        let lines = [Stroke::new(width + 2.5, dark), Stroke::new(width, tint)];
        match &mark.shape {
            Shape::Box { rect } => {
                let r = self.rect(rect).expand(4.0);
                for s in lines {
                    self.painter
                        .rect_stroke(r, CornerRadius::same(8), s, StrokeKind::Middle);
                }
                self.tag_on(r, &mark.text, tint, alpha);
            }
            Shape::Ellipse { rect } => {
                let r = self.rect(rect).expand(3.0);
                for s in lines {
                    self.painter
                        .add(egui::epaint::EllipseShape::stroke(r.center(), r.size() / 2.0, s));
                }
                self.tag_on(r, &mark.text, tint, alpha);
            }
            Shape::Path { points, arrow } => {
                let points: Vec<Pos2> = points.iter().map(|p| self.at(p)).collect();
                for s in lines {
                    self.painter.add(Paint::line(points.clone(), s));
                    if let (true, [.., from, to]) = (arrow, points.as_slice()) {
                        self.head(*from, *to, s);
                    }
                }
                if let Some(first) = points.first() {
                    let first = Rect::from_center_size(*first, Vec2::splat(6.0));
                    self.tag_on(first, &mark.text, tint, alpha);
                }
            }
            Shape::Step { n, at } => {
                let at = self.at(at);
                self.painter.circle_filled(at, 15.5, dark);
                self.painter.circle_filled(at, 14.0, tint);
                let ink = Color32::BLACK.gamma_multiply(alpha);
                self.painter
                    .text(at, Align2::CENTER_CENTER, n, FontId::proportional(15.0), ink);
                if !mark.text.is_empty() {
                    self.tag(at + vec2(20.0, -13.0), &mark.text, tint, alpha);
                }
            }
            Shape::Label { at } => self.tag(self.at(at), &mark.text, tint, alpha),
            Shape::Card { at } => self.card(at.as_ref().map(|p| self.at(p)), &mark.text, alpha),
            Shape::Click { at } => {
                let at = self.at(at);
                let left = 1.0 - (age / (CLICK * 0.6)).min(1.0);
                let radius = 26.0 - 18.0 * left.powi(3);
                let blue = color("blue").gamma_multiply(alpha);
                self.painter.circle_filled(at, 5.0, blue);
                self.painter.circle_stroke(at, radius, Stroke::new(5.0, dark));
                self.painter.circle_stroke(at, radius, Stroke::new(3.0, blue));
            }
            Shape::Screen { .. } | Shape::Erase { .. } | Shape::Clear => {}
        }
    }

    fn head(&self, from: Pos2, to: Pos2, stroke: Stroke) {
        let back = (from - to).normalized() * (9.0 + 2.0 * stroke.width);
        for turn in [0.5, -0.5] {
            let side = egui::emath::Rot2::from_angle(turn) * back;
            self.painter.line_segment([to, to + side], stroke);
        }
    }

    /// A tag above `r`, or below it at the top of the screen.
    fn tag_on(&self, r: Rect, text: &str, tint: Color32, alpha: f32) {
        if text.is_empty() {
            return;
        }
        let above = r.top() - 36.0;
        let y = if above > self.screen.top() {
            above
        } else {
            r.bottom() + 8.0
        };
        self.tag(pos2(r.left(), y), text, tint, alpha);
    }

    fn tag(&self, at: Pos2, text: &str, tint: Color32, alpha: f32) {
        let ink = Color32::WHITE.gamma_multiply(alpha);
        let text = self
            .painter
            .layout_no_wrap(text.into(), FontId::proportional(15.0), ink);
        let r = self.inside(Rect::from_min_size(at, text.size() + vec2(18.0, 8.0)));
        self.paper(r, 7, Stroke::new(1.5, tint), alpha);
        self.painter.galley(r.min + vec2(9.0, 4.0), text, ink);
    }

    fn card(&self, at: Option<Pos2>, text: &str, alpha: f32) {
        let mut job = card_text(text, 16.0, alpha);
        job.wrap.max_width = (self.screen.width() * 0.45).clamp(240.0, 620.0);
        let text = self.painter.layout_job(job);
        let size = text.size() + vec2(36.0, 28.0);
        let low = pos2(
            self.screen.center().x - size.x / 2.0,
            self.screen.bottom() - size.y - 64.0,
        );
        let r = self.inside(Rect::from_min_size(at.unwrap_or(low), size));
        let edge = Color32::from_white_alpha((46.0 * alpha) as u8);
        self.paper(r, 14, Stroke::new(1.0, edge), alpha);
        self.painter.galley(r.min + vec2(18.0, 14.0), text, Color32::WHITE);
    }

    fn paper(&self, r: Rect, corner: u8, edge: Stroke, alpha: f32) {
        let fill = PAPER.gamma_multiply(alpha);
        self.painter
            .rect(r, CornerRadius::same(corner), fill, edge, StrokeKind::Inside);
    }

    fn inside(&self, r: Rect) -> Rect {
        let max = (self.screen.max - r.size()).max(self.screen.min);
        Rect::from_min_size(r.min.clamp(self.screen.min, max), r.size())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> Overlay {
        Overlay {
            input: channel().1,
            drawn: Vec::new(),
            screen: [0.0; 4],
            closing: false,
            glow: None,
        }
    }

    fn label(x: f64, id: &str, keep: bool) -> Mark {
        Mark {
            text: "t".into(),
            id: id.into(),
            keep,
            ..Shape::Label { at: [x, 10.0] }.into()
        }
    }

    #[test]
    fn a_name_replaces_and_erases_and_a_place_erases() {
        let mut o = empty();
        o.add(label(10.0, "a", false));
        o.add(label(500.0, "a", false));
        assert_eq!(o.drawn.len(), 1);
        o.add(label(10.0, "", false));
        let rect = Some([0.0, 0.0, 50.0, 50.0]);
        o.add(Shape::Erase { rect }.into());
        assert_eq!(o.drawn.len(), 1);
        o.add(Mark {
            id: "a".into(),
            ..Shape::Erase { rect: None }.into()
        });
        assert!(o.drawn.is_empty());
    }

    #[test]
    fn the_oldest_one_that_is_not_kept_makes_room() {
        let mut o = empty();
        o.add(label(1.0, "", true));
        for _ in 0..MOST {
            o.add(label(2.0, "", false));
        }
        assert_eq!(o.drawn.len(), MOST);
        assert!(o.drawn[0].mark.keep);
        o.add(Shape::Clear.into());
        assert!(o.drawn.is_empty());
    }

    #[test]
    fn the_light_keeps_to_the_edges_and_fades_to_nothing() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0));
        let mesh = light(screen, 3.0, 1.0);
        assert!(mesh.is_valid());
        let quiet = screen.shrink(REACH * 2.0);
        assert!(
            mesh.vertices
                .iter()
                .all(|v| !quiet.contains(v.pos) && screen.expand(0.1).contains(v.pos))
        );
        let on_edge = |v: &&egui::epaint::Vertex| !screen.shrink(0.5).contains(v.pos);
        assert!(mesh.vertices.iter().filter(on_edge).all(|v| v.color.a() > 100));
        assert!(
            light(screen, 3.0, 0.0)
                .vertices
                .iter()
                .all(|v| v.color == Color32::TRANSPARENT)
        );
    }

    #[test]
    fn long_text_stays_longer_and_colors_are_read() {
        let mut m = label(0.0, "", false);
        let short = stays(&m);
        m.text = "word ".repeat(60);
        assert!(stays(&m) > short + 10.0 && stays(&m) <= 60.0);
        assert_eq!(color("#ff0000"), Color32::from_rgb(255, 0, 0));
        assert_eq!(color("nothing"), ORANGE);
        let text = "## Print\n- `Ctrl+P`";
        assert_eq!(card_text(text, 16.0, 1.0).text, "Print\n•  Ctrl+P");
        assert_eq!(plain(text), "Print\n•  Ctrl+P");
    }
}
