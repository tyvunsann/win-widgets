use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText, Vec2};

use crate::claude::{self, ClaudeState, Limit};
use crate::config::CONFIG;
use crate::media::{self, MediaCmd, Track};
use crate::weather::{self, WeatherState};

// ---- Layout ----
const CARD_ROUNDING: f32 = 22.0;
const CARD_PAD: f32 = 16.0;
const CARD_HEIGHT: f32 = 160.0;
const WEATHER_WIDTH: f32 = 160.0;
const MEDIA_WIDTH: f32 = 360.0;
const CLAUDE_WIDTH: f32 = 200.0;
const ART_SIZE: f32 = CARD_HEIGHT - CARD_PAD * 2.0;
const GAP: f32 = 12.0;
const EDGE: f32 = 4.0;

// ---- Widgets: each one runs as its own process with its own window ----
// (Separate processes because egui can only make the main window of a process
// transparent; extra windows get a black background.)
#[derive(Clone, Copy, PartialEq)]
pub enum Widget {
    Weather,
    Media,
    Claude,
}

impl Widget {
    pub const ALL: [Widget; 3] = [Widget::Weather, Widget::Media, Widget::Claude];

    pub fn from_key(key: &str) -> Option<Widget> {
        Widget::ALL.into_iter().find(|w| w.key() == key)
    }

    pub fn key(self) -> &'static str {
        match self {
            Widget::Weather => "weather",
            Widget::Media => "media",
            Widget::Claude => "claude",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Widget::Weather => "Desk Widgets – Weather",
            Widget::Media => "Desk Widgets – Music",
            Widget::Claude => "Desk Widgets – Claude",
        }
    }

    fn width(self) -> f32 {
        match self {
            Widget::Weather => WEATHER_WIDTH,
            Widget::Media => MEDIA_WIDTH,
            Widget::Claude => CLAUDE_WIDTH,
        }
    }
}

/// Window size in screen points for a widget at a given scale.
pub fn widget_size(w: Widget, scale: f32) -> Vec2 {
    Vec2::new(w.width() + EDGE * 2.0, CARD_HEIGHT + EDGE * 2.0) * scale
}

// ---- Saved settings (size and window positions), in %LOCALAPPDATA%\desk-widgets ----
const MIN_SCALE: f32 = 0.6;
const MAX_SCALE: f32 = 3.0;
const SCALE_STEP: f32 = 1.1;

fn settings_file(name: &str) -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("LOCALAPPDATA")?;
    Some(std::path::PathBuf::from(dir).join("desk-widgets").join(name))
}

fn write_setting(name: &str, contents: String) {
    if let Some(path) = settings_file(name) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, contents);
    }
}

fn read_setting(name: &str) -> Option<String> {
    std::fs::read_to_string(settings_file(name)?).ok()
}

/// A widget's saved size; falls back to the shared size from earlier
/// versions, then to the default in config.rs.
pub fn saved_scale(w: Widget) -> f32 {
    read_setting(&format!("scale-{}.txt", w.key()))
        .or_else(|| read_setting("scale.txt"))
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|s| s.is_finite())
        .unwrap_or(CONFIG.scale)
        .clamp(MIN_SCALE, MAX_SCALE)
}

fn save_scale(w: Widget, scale: f32) {
    write_setting(&format!("scale-{}.txt", w.key()), format!("{scale:.3}"));
}

fn parse_pos(text: &str) -> Option<egui::Pos2> {
    let mut parts = text.split_whitespace();
    let x: f32 = parts.next()?.parse().ok()?;
    let y: f32 = parts.next()?.parse().ok()?;
    (x.is_finite() && y.is_finite()).then(|| egui::pos2(x, y))
}

/// A widget's saved window position (screen points). Without one, the
/// widgets start in a row at `CONFIG.position`.
pub fn saved_position(w: Widget) -> egui::Pos2 {
    if let Some(p) = read_setting(&format!("position-{}.txt", w.key())).and_then(|s| parse_pos(&s)) {
        return p;
    }
    // Positions saved by the previous version, all in one file.
    let old = read_setting("positions.txt").unwrap_or_default();
    let prefix = format!("{} ", w.key());
    if let Some(p) = old.lines().find_map(|l| parse_pos(l.strip_prefix(&prefix)?)) {
        return p;
    }

    let mut x = CONFIG.position[0];
    for other in Widget::ALL {
        if other == w {
            break;
        }
        x += (other.width() + GAP) * saved_scale(other);
    }
    egui::pos2(x, CONFIG.position[1])
}

fn save_position(w: Widget, p: egui::Pos2) {
    write_setting(&format!("position-{}.txt", w.key()), format!("{:.0} {:.0}", p.x, p.y));
}

// ---- Colors (premultiplied alpha) ----
const WEATHER_BG: Color32 = Color32::from_rgba_premultiplied(35, 84, 150, 225);
const MEDIA_BG: Color32 = Color32::from_rgba_premultiplied(37, 37, 41, 235);
const CARD_BORDER: Color32 = Color32::from_rgba_premultiplied(40, 40, 40, 40);
const TEXT: Color32 = Color32::WHITE;
const TEXT_DIM: Color32 = Color32::from_rgb(178, 178, 186);
const ACCENT: Color32 = Color32::from_rgb(255, 78, 69);
const CLAUDE_BG: Color32 = Color32::from_rgba_premultiplied(40, 33, 30, 235);
const CLAUDE_ORANGE: Color32 = Color32::from_rgb(217, 119, 87);
const OK_GREEN: Color32 = Color32::from_rgb(76, 217, 100);
const WARN_YELLOW: Color32 = Color32::from_rgb(255, 204, 0);
const WARN_ORANGE: Color32 = Color32::from_rgb(255, 149, 0);

/// The other widget processes, started and watched by the main (weather) one.
pub struct Children(Vec<(Widget, std::process::Child)>);

impl Children {
    /// Start the media and Claude widgets as separate processes. Each gets a
    /// pipe on stdin; when this process exits the pipe closes and they quit.
    pub fn spawn() -> Self {
        Children(
            [Widget::Media, Widget::Claude]
                .into_iter()
                .filter_map(|w| Some((w, spawn_widget(w)?)))
                .collect(),
        )
    }
}

fn spawn_widget(w: Widget) -> Option<std::process::Child> {
    std::process::Command::new(std::env::current_exe().ok()?)
        .args(["--widget", w.key()])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .ok()
}

/// In a widget started by the main process: quit when the main process does.
pub fn exit_with_parent() {
    std::thread::spawn(|| {
        use std::io::Read;
        let mut buf = [0u8; 64];
        loop {
            match std::io::stdin().read(&mut buf) {
                Ok(0) | Err(_) => std::process::exit(0),
                Ok(_) => {}
            }
        }
    });
}

pub struct DeskApp {
    widget: Widget,
    media: Option<(Arc<Mutex<Option<Track>>>, mpsc::Sender<MediaCmd>)>,
    weather: Option<(Arc<Mutex<WeatherState>>, mpsc::Sender<()>)>,
    claude: Option<(Arc<Mutex<ClaudeState>>, mpsc::Sender<()>)>,
    /// Only in the main process.
    children: Option<Children>,
    /// (art_id, texture) — None texture means the image failed to decode.
    art: Option<(u64, Option<egui::TextureHandle>)>,
    on_top: bool,
    /// The scale the window is currently sized for.
    scale: f32,
    /// Where the window is now, for saving.
    position: egui::Pos2,
}

impl DeskApp {
    pub fn new(cc: &eframe::CreationContext<'_>, widget: Widget, children: Option<Children>) -> Self {
        let ctx = &cc.egui_ctx;
        ctx.set_visuals(egui::Visuals::dark());
        // Scale the whole UI uniformly (text, art, spacing, rounding).
        let scale = saved_scale(widget);
        ctx.set_zoom_factor(scale);
        // Let clicks on text fall through so the whole widget is draggable.
        ctx.style_mut(|s| s.interaction.selectable_labels = false);

        let mut app = Self {
            widget,
            media: None,
            weather: None,
            claude: None,
            children,
            art: None,
            on_top: CONFIG.start_on_top,
            scale,
            position: saved_position(widget),
        };
        match widget {
            Widget::Media => {
                let shared = Arc::new(Mutex::new(None));
                app.media = Some((shared.clone(), media::spawn(shared, ctx.clone())));
            }
            Widget::Weather => {
                let shared = Arc::new(Mutex::new(WeatherState::default()));
                app.weather = Some((shared.clone(), weather::spawn(shared, ctx.clone())));
            }
            Widget::Claude => {
                let shared = Arc::new(Mutex::new(ClaudeState::default()));
                app.claude = Some((shared.clone(), claude::spawn(shared, ctx.clone())));
            }
        }
        app
    }

    /// Main process only: if a widget quit from its menu, quit everything;
    /// if it crashed, start it again.
    fn watch_children(&mut self, ctx: &egui::Context) {
        let Some(children) = &mut self.children else {
            return;
        };
        let mut quit = false;
        for (w, child) in &mut children.0 {
            if let Ok(Some(status)) = child.try_wait() {
                if status.success() {
                    quit = true;
                } else if let Some(new) = spawn_widget(*w) {
                    *child = new;
                }
            }
        }
        if quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    /// After any zoom change (Ctrl+scroll, the menu, or egui's built-in
    /// Ctrl +/−/0 keys), clamp it, resize the window and save it.
    fn sync_scale(&mut self, ctx: &egui::Context) {
        let zoom = ctx.zoom_factor();
        let clamped = zoom.clamp(MIN_SCALE, MAX_SCALE);
        if clamped != zoom {
            ctx.set_zoom_factor(clamped);
        }
        if (clamped - self.scale).abs() > 0.001 {
            self.scale = clamped;
            // Viewport commands are in zoomed points, so the unscaled size
            // becomes the right on-screen size at the new zoom.
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(widget_size(self.widget, 1.0)));
            save_scale(self.widget, clamped);
            ctx.request_repaint();
        }
    }

    /// Remember where the window is, so it reopens there.
    fn track_position(&mut self, ctx: &egui::Context) {
        let Some(rect) = ctx.input(|i| i.viewport().outer_rect) else {
            return;
        };
        // egui reports points after zoom; the OS position is before zoom.
        let pos = (rect.min.to_vec2() * ctx.zoom_factor()).to_pos2();
        if (pos - self.position).length() > 0.5 {
            self.position = pos;
            save_position(self.widget, pos);
        }
    }

    /// Upload new album art to the GPU when the track's art changes.
    fn sync_art(&mut self, ctx: &egui::Context, track: Option<&Track>) {
        let Some((id, bytes)) = track.and_then(|t| t.art.clone().map(|b| (t.art_id, b))) else {
            return;
        };
        if self.art.as_ref().map(|(i, _)| *i) == Some(id) {
            return;
        }
        let tex = image::load_from_memory(&bytes).ok().map(|img| {
            let rgba = img.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let color_image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            ctx.load_texture("album-art", color_image, egui::TextureOptions::LINEAR)
        });
        self.art = Some((id, tex));
    }

    fn art_for(&self, t: &Track) -> Option<&egui::TextureHandle> {
        if t.art.is_none() {
            return None;
        }
        match &self.art {
            Some((id, Some(tex))) if *id == t.art_id => Some(tex),
            _ => None,
        }
    }

    fn menu(&mut self, ui: &mut egui::Ui) {
        if ui.checkbox(&mut self.on_top, "Keep on top").changed() {
            let level = if self.on_top {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::AlwaysOnBottom
            };
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
            ui.close_menu();
        }
        ui.horizontal(|ui| {
            ui.label(format!("Size {:.0}%", self.scale * 100.0));
            let ctx = ui.ctx().clone();
            if ui.button(" − ").clicked() {
                ctx.set_zoom_factor(self.scale / SCALE_STEP);
            }
            if ui.button(" + ").clicked() {
                ctx.set_zoom_factor(self.scale * SCALE_STEP);
            }
            if ui.button("Reset").clicked() {
                ctx.set_zoom_factor(CONFIG.scale);
            }
        });
        ui.label(RichText::new("Tip: Ctrl + scroll to resize").size(11.0).color(TEXT_DIM));
        ui.separator();
        let refresh = self.weather.as_ref().map(|w| &w.1).or(self.claude.as_ref().map(|c| &c.1));
        if let Some(tx) = refresh {
            if ui.button("Refresh").clicked() {
                let _ = tx.send(());
                ui.close_menu();
            }
            ui.separator();
        }
        if ui.button("Quit all widgets").clicked() {
            // A widget exiting normally tells the main process to quit them all;
            // the main process quitting closes the others.
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn media_card(&self, ui: &mut egui::Ui, track: Option<&Track>) {
        let Some((_, media_tx)) = &self.media else {
            return;
        };
        card(ui, MEDIA_WIDTH, MEDIA_BG, |ui| {
            let Some(t) = track else {
                ui.label(RichText::new("NOW PLAYING").size(11.0).strong().color(ACCENT));
                ui.add_space(28.0);
                ui.label(RichText::new("Nothing playing").size(17.0).strong().color(TEXT));
                ui.label(
                    RichText::new("Play something on YouTube Music")
                        .size(12.5)
                        .color(TEXT_DIM),
                );
                return;
            };

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;

                // Album art (or a placeholder)
                let art_size = Vec2::splat(ART_SIZE);
                match self.art_for(t) {
                    Some(tex) => {
                        ui.add(
                            egui::Image::from_texture(egui::load::SizedTexture::from_handle(tex))
                                .fit_to_exact_size(art_size)
                                .rounding(12.0),
                        );
                    }
                    None => {
                        let (rect, _) = ui.allocate_exact_size(art_size, egui::Sense::hover());
                        ui.painter().rect_filled(rect, 12.0, Color32::from_rgb(58, 58, 62));
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "♪",
                            egui::FontId::proportional(44.0),
                            TEXT_DIM,
                        );
                    }
                }

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;

                    let status = if t.playing { "NOW PLAYING" } else { "PAUSED" };
                    ui.label(RichText::new(status).size(11.0).strong().color(ACCENT));

                    ui.add(
                        egui::Label::new(RichText::new(&t.title).size(15.5).strong().color(TEXT))
                            .truncate(),
                    );
                    let subtitle = if t.artist.is_empty() { &t.album } else { &t.artist };
                    ui.add(
                        egui::Label::new(RichText::new(subtitle).size(12.5).color(TEXT_DIM))
                            .truncate(),
                    );

                    ui.add_space(6.0);
                    if t.duration_secs > 0.0 {
                        progress_bar(ui, t);
                    }

                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 20.0;
                        let button = |ui: &mut egui::Ui, glyph: &str| -> bool {
                            ui.add(
                                egui::Button::new(RichText::new(glyph).size(19.0).color(TEXT))
                                    .frame(false),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        };
                        if button(ui, "⏮") {
                            let _ = media_tx.send(MediaCmd::Previous);
                        }
                        if button(ui, if t.playing { "⏸" } else { "▶" }) {
                            let _ = media_tx.send(MediaCmd::PlayPause);
                        }
                        if button(ui, "⏭") {
                            let _ = media_tx.send(MediaCmd::Next);
                        }
                    });
                });
            });
        });
    }
}

impl eframe::App for DeskApp {
    // Fully transparent window background; only the cards are drawn.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.watch_children(ctx);

        // Ctrl+scroll resizes this widget.
        let delta = ctx.input(|i| i.zoom_delta());
        if delta != 1.0 {
            ctx.set_zoom_factor(ctx.zoom_factor() * delta);
        }
        self.track_position(ctx);

        let track = self.media.as_ref().and_then(|m| m.0.lock().unwrap().clone());
        let weather = self.weather.as_ref().map(|w| w.0.lock().unwrap().clone());
        let claude = self.claude.as_ref().map(|c| c.0.lock().unwrap().clone());
        self.sync_art(ctx, track.as_ref());

        if claude.is_some() {
            // Keep "resets in …" countdowns current.
            ctx.request_repaint_after(Duration::from_secs(30));
        }
        // Keep the progress bar moving while music plays.
        if track.as_ref().is_some_and(|t| t.playing) {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::none().inner_margin(EDGE))
            .show(ctx, |ui| {
                // Drag anywhere to move; right-click for the menu.
                let background = ui.interact(
                    ui.max_rect(),
                    ui.id().with("window-drag"),
                    egui::Sense::click_and_drag(),
                );
                if background.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                background.context_menu(|ui| self.menu(ui));

                if let Some(w) = &weather {
                    weather_card(ui, w);
                } else if let Some(c) = &claude {
                    claude_card(ui, c);
                } else {
                    self.media_card(ui, track.as_ref());
                }
            });

        self.sync_scale(ctx);
    }
}

fn card(ui: &mut egui::Ui, width: f32, fill: Color32, add: impl FnOnce(&mut egui::Ui)) {
    // Give each card its own top-to-bottom layout. Without this, the card would
    // inherit the parent's left-to-right row and squash its contents sideways.
    let size = Vec2::new(width, CARD_HEIGHT);
    ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| {
        egui::Frame::none()
            .fill(fill)
            .rounding(CARD_ROUNDING)
            .stroke(egui::Stroke::new(1.0_f32, CARD_BORDER))
            .inner_margin(CARD_PAD)
            .show(ui, |ui| {
                ui.set_width(width - CARD_PAD * 2.0);
                ui.set_height(CARD_HEIGHT - CARD_PAD * 2.0);
                add(ui);
            });
    });
}

fn weather_card(ui: &mut egui::Ui, state: &WeatherState) {
    card(ui, WEATHER_WIDTH, WEATHER_BG, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.label(RichText::new(CONFIG.city).size(14.0).strong().color(TEXT));

        match &state.data {
            Some(w) => {
                ui.label(RichText::new(degrees(w.temp)).size(46.0).color(TEXT));
                let (icon, label) = weather::describe(w.code, w.is_day);
                // Bottom-up: first item added sits at the very bottom.
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(
                        RichText::new(format!("H:{}  L:{}", degrees(w.high), degrees(w.low)))
                            .size(12.5)
                            .strong()
                            .color(TEXT),
                    );
                    ui.label(RichText::new(label).size(12.5).strong().color(TEXT));
                    weather_icon(ui, w.code, w.is_day, icon);
                });
            }
            None => {
                ui.add_space(30.0);
                let msg = if state.error.is_some() { "Weather unavailable" } else { "Loading…" };
                ui.label(RichText::new(msg).size(13.0).color(TEXT_DIM));
            }
        }
    });
}

// ---- Weather icons (drawn with shapes; the default font lacks these emoji) ----
const SUN: Color32 = Color32::from_rgb(255, 210, 80);
const MOON: Color32 = Color32::from_rgb(240, 236, 214);
const CLOUD: Color32 = Color32::from_rgb(232, 238, 247);
const ICON_SIZE: f32 = 26.0;

fn weather_icon(ui: &mut egui::Ui, code: i64, is_day: bool, glyph: &str) {
    let sun_or_moon = |p: &egui::Painter, c: egui::Pos2, s: f32| {
        if is_day {
            paint_sun(p, c, s)
        } else {
            paint_moon(p, c, s)
        }
    };

    match code {
        0 | 1 | 2 | 3 => {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(ICON_SIZE), egui::Sense::hover());
            let p = ui.painter();
            let c = rect.center();
            match code {
                0 | 1 => sun_or_moon(p, c, 1.0),
                2 => {
                    sun_or_moon(p, c + egui::vec2(-4.0, -4.0), 0.8);
                    paint_cloud(p, c + egui::vec2(3.0, 3.0), 0.75);
                }
                _ => paint_cloud(p, c, 1.0),
            }
        }
        // Other conditions keep their text glyph.
        _ => {
            ui.label(RichText::new(glyph).size(16.0).color(TEXT));
        }
    }
}

fn paint_sun(p: &egui::Painter, c: egui::Pos2, s: f32) {
    p.circle_filled(c, 6.0 * s, SUN);
    let stroke = egui::Stroke::new(2.0 * s, SUN);
    for i in 0..8 {
        let dir = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
        p.line_segment([c + dir * 8.5 * s, c + dir * 12.0 * s], stroke);
    }
}

/// A crescent: the outer disc minus an offset disc, tilted slightly.
fn paint_moon(p: &egui::Painter, c: egui::Pos2, s: f32) {
    let (r, d, r2) = (9.0 * s, 6.0 * s, 8.0 * s);
    let rot = egui::emath::Rot2::from_angle(-0.35);
    let to_screen = |x: f32, y: f32| c + rot * egui::vec2(x, y);

    const N: usize = 32;
    let mut left = Vec::with_capacity(N + 1);
    let mut right = Vec::with_capacity(N + 1);
    for i in 0..=N {
        let y = -r + 2.0 * r * i as f32 / N as f32;
        let half = (r * r - y * y).max(0.0).sqrt();
        let mut xr = half;
        if y.abs() < r2 {
            xr = xr.min(d - (r2 * r2 - y * y).sqrt());
        }
        left.push(to_screen(-half, y));
        right.push(to_screen(xr.max(-half), y));
    }

    let mut mesh = egui::Mesh::default();
    for i in 0..=N {
        mesh.colored_vertex(left[i], MOON);
        mesh.colored_vertex(right[i], MOON);
    }
    for i in 0..N as u32 {
        let (a, b) = (2 * i, 2 * i + 1);
        mesh.add_triangle(a, b, a + 2);
        mesh.add_triangle(b, a + 3, a + 2);
    }
    p.add(egui::Shape::mesh(mesh));

    // Thin outline for smooth (anti-aliased) edges.
    let mut outline = left;
    outline.extend(right.into_iter().rev());
    p.add(egui::Shape::closed_line(outline, egui::Stroke::new(1.0_f32, MOON)));
}

fn paint_cloud(p: &egui::Painter, c: egui::Pos2, s: f32) {
    let at = |x: f32, y: f32| c + egui::vec2(x, y) * s;
    p.circle_filled(at(-5.0, 2.0), 4.5 * s, CLOUD);
    p.circle_filled(at(0.0, -1.0), 6.0 * s, CLOUD);
    p.circle_filled(at(5.0, 2.0), 4.5 * s, CLOUD);
    p.rect_filled(
        egui::Rect::from_min_max(at(-5.0, 2.0), at(5.0, 6.5)),
        0.0,
        CLOUD,
    );
}

fn progress_bar(ui: &mut egui::Ui, t: &Track) {
    let pos = t.current_position();
    let frac = (pos / t.duration_secs).clamp(0.0, 1.0) as f32;

    bar(ui, frac, 4.0, TEXT);

    ui.horizontal(|ui| {
        ui.label(RichText::new(fmt_time(pos)).size(10.5).color(TEXT_DIM));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let remaining = format!("-{}", fmt_time(t.duration_secs - pos));
            ui.label(RichText::new(remaining).size(10.5).color(TEXT_DIM));
        });
    });
}

/// A full-width rounded bar filled to `frac` (0–1).
fn bar(ui: &mut egui::Ui, frac: f32, height: f32, fill: Color32) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), egui::Sense::hover());
    let r = height / 2.0;
    ui.painter().rect_filled(rect, r, Color32::from_white_alpha(45));
    let mut filled = rect;
    filled.set_width(rect.width() * frac.clamp(0.0, 1.0));
    ui.painter().rect_filled(filled, r, fill);
}

fn claude_card(ui: &mut egui::Ui, state: &ClaudeState) {
    card(ui, CLAUDE_WIDTH, CLAUDE_BG, |ui| {
        ui.spacing_mut().item_spacing.y = 3.0;

        // Header: "CLAUDE" on the left, service status on the right.
        ui.horizontal(|ui| {
            ui.label(RichText::new("CLAUDE").size(11.0).strong().color(CLAUDE_ORANGE));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (color, text, tip) = match &state.service {
                    Some(s) => {
                        let (color, text) = match s.indicator.as_str() {
                            "none" => (OK_GREEN, "Operational"),
                            "minor" => (WARN_YELLOW, "Degraded"),
                            "major" => (WARN_ORANGE, "Partial outage"),
                            "critical" => (ACCENT, "Major outage"),
                            _ => (TEXT_DIM, "Unknown"),
                        };
                        (color, text, s.description.clone())
                    }
                    None if state.loaded => {
                        (TEXT_DIM, "Unknown", "Couldn't reach status.claude.com".to_string())
                    }
                    None => (TEXT_DIM, "…", "Loading".to_string()),
                };
                ui.label(RichText::new(text).size(11.0).color(TEXT)).on_hover_text(tip);
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, color);
            });
        });

        ui.add_space(8.0);
        match (&state.usage, &state.usage_error) {
            (Some(u), _) => {
                usage_row(ui, "Session", u.session.as_ref());
                ui.add_space(6.0);
                usage_row(ui, "Weekly", u.weekly.as_ref());
            }
            (None, Some(e)) => {
                ui.add_space(14.0);
                ui.label(RichText::new(e).size(12.5).color(TEXT_DIM));
            }
            (None, None) => {
                ui.add_space(14.0);
                ui.label(RichText::new("Loading…").size(13.0).color(TEXT_DIM));
            }
        }
    });
}

fn usage_row(ui: &mut egui::Ui, name: &str, limit: Option<&Limit>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).size(13.0).strong().color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let pct = limit.map_or("—".to_string(), |l| format!("{:.0}%", l.percent));
            ui.label(RichText::new(pct).size(13.0).strong().color(TEXT));
        });
    });
    let Some(l) = limit else { return };

    let color = match l.percent {
        p if p >= 90.0 => ACCENT,
        p if p >= 75.0 => WARN_YELLOW,
        _ => CLAUDE_ORANGE,
    };
    bar(ui, (l.percent / 100.0) as f32, 5.0, color);

    if let Some(t) = l.resets_at {
        let text = format!("Resets in {}", claude::fmt_until(t));
        ui.label(RichText::new(text).size(10.5).color(TEXT_DIM));
    }
}

fn degrees(x: f64) -> String {
    format!("{}°", x.round() as i64)
}

fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}