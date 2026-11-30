//! Main window (egui): sidebar navigation, sync page (drop zone, CD prompt,
//! activity), music/podcast library and settings. Icons are Phosphor.

use crate::cd::AudioCd;
use crate::config::{FormatKind, Settings};
use crate::ipod::device::MODEL_KEYS;
use crate::ipod::itunesdb::{fold, TrackInfo};
use crate::sync::{Engine, IpodView, JobStatus, PodcastQuestion};
use crate::Bridge;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, RichText, Sense, Stroke, Theme, Vec2,
};
use egui_phosphor::regular as icon;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

// ---------------------------------------------------------------- palette

#[derive(Clone, Copy)]
struct Pal {
    accent: Color32,
    accent_soft: Color32,
    bg: Color32,
    sidebar: Color32,
    card: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    green: Color32,
    danger: Color32,
    hover: Color32,
}

fn pal(ui: &egui::Ui) -> Pal {
    if ui.visuals().dark_mode {
        Pal {
            accent: Color32::from_rgb(0xFF, 0x63, 0x52),
            accent_soft: Color32::from_rgba_unmultiplied(0xFF, 0x63, 0x52, 38),
            bg: Color32::from_rgb(0x1C, 0x1C, 0x1E),
            sidebar: Color32::from_rgb(0x24, 0x24, 0x27),
            card: Color32::from_rgb(0x2A, 0x2A, 0x2D),
            border: Color32::from_rgb(0x3A, 0x3A, 0x3E),
            text: Color32::from_rgb(0xF2, 0xF2, 0xF4),
            muted: Color32::from_rgb(0x9A, 0x9A, 0xA2),
            green: Color32::from_rgb(0x34, 0xC7, 0x59),
            danger: Color32::from_rgb(0xFF, 0x5A, 0x5F),
            hover: Color32::from_rgb(0x33, 0x33, 0x37),
        }
    } else {
        Pal {
            accent: Color32::from_rgb(0xE8, 0x45, 0x34),
            accent_soft: Color32::from_rgba_unmultiplied(0xE8, 0x45, 0x34, 26),
            bg: Color32::from_rgb(0xF6, 0xF6, 0xF8),
            sidebar: Color32::from_rgb(0xEC, 0xEC, 0xF0),
            card: Color32::WHITE,
            border: Color32::from_rgb(0xE3, 0xE3, 0xE8),
            text: Color32::from_rgb(0x1D, 0x1D, 0x1F),
            muted: Color32::from_rgb(0x7C, 0x7C, 0x85),
            green: Color32::from_rgb(0x28, 0xA7, 0x45),
            danger: Color32::from_rgb(0xD9, 0x2D, 0x2D),
            hover: Color32::from_rgb(0xF0, 0xF0, 0xF3),
        }
    }
}

pub fn human_bytes(b: u64) -> String {
    let gb = b as f64 / 1_000_000_000.0;
    if gb >= 1.0 { format!("{gb:.1} GB").replace('.', ",") } else { format!("{:.0} MB", b as f64 / 1_000_000.0) }
}

fn human_duration(secs: u32) -> String {
    if secs >= 3600 {
        format!("{}h {:02}min", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

// ---------------------------------------------------------------- app

#[derive(PartialEq, Clone, Copy)]
enum Page {
    Sync,
    Library,
    Settings,
}

#[derive(PartialEq, Clone, Copy)]
enum Filter {
    All,
    Music,
    Podcasts,
}

pub struct App {
    engine: Engine,
    bridge: Bridge,
    page: Page,
    settings: Settings,
    selected: HashSet<u64>,
    search: String,
    filter: Filter,
    confirm_delete: bool,
    logo: Option<egui::TextureHandle>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, engine: Engine, bridge: Bridge) -> App {
        let ctx = cc.egui_ctx.clone();
        *bridge.ctx.lock().unwrap() = Some(ctx.clone());
        engine.on_change(std::sync::Arc::new(move || ctx.request_repaint()));
        setup_style(&cc.egui_ctx);
        let logo = image::load_from_memory(include_bytes!("../assets/app-icon-512.png")).ok().map(|img| {
            let img = img.resize(96, 96, image::imageops::FilterType::Lanczos3).to_rgba8();
            let size = [img.width() as usize, img.height() as usize];
            cc.egui_ctx.load_texture(
                "logo",
                egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()),
                egui::TextureOptions::LINEAR,
            )
        });
        let settings = engine.settings.read().unwrap().clone();
        App {
            engine,
            bridge,
            page: Page::Sync,
            settings,
            selected: HashSet::new(),
            search: String::new(),
            filter: Filter::All,
            confirm_delete: false,
            logo,
        }
    }

    fn save_settings(&self) {
        self.settings.save();
        *self.engine.settings.write().unwrap() = self.settings.clone();
    }

    fn go(&mut self, page: Page) {
        if page == Page::Library && self.page != Page::Library {
            self.selected.clear();
            self.engine.load_library();
        }
        self.page = page;
    }
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |s| {
            s.spacing.item_spacing = Vec2::new(8.0, 8.0);
            s.spacing.button_padding = Vec2::new(12.0, 6.0);
            s.spacing.interact_size.y = 28.0;
            let r = CornerRadius::same(8);
            let w = &mut s.visuals.widgets;
            for wv in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                wv.corner_radius = r;
            }
            w.inactive.bg_stroke = Stroke::NONE;
            s.visuals.window_corner_radius = CornerRadius::same(14);
            let accent = if theme == Theme::Dark {
                Color32::from_rgb(0xFF, 0x63, 0x52)
            } else {
                Color32::from_rgb(0xE8, 0x45, 0x34)
            };
            s.visuals.selection.bg_fill = accent;
            s.visuals.selection.stroke = Stroke::new(1.5, Color32::WHITE);
            s.visuals.hyperlink_color = accent;
            s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(13.5));
            s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(13.5));
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Closing the window keeps iSync running in the menu bar.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            crate::tray::hide_dock_icon();
        }
        if self.bridge.open_settings.swap(false, Ordering::SeqCst) {
            self.page = Page::Settings;
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            self.engine.sync_files(dropped);
            self.page = Page::Sync;
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let p = pal(ui);

        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(218.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.sidebar).inner_margin(Margin::symmetric(14, 16)))
            .show(ui, |ui| self.sidebar(ui, p));

        egui::CentralPanel::no_frame()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(28, 22)))
            .show(ui, |ui| match self.page {
                Page::Sync => self.sync_page(ui, p, hovering),
                Page::Library => self.library_page(ui, p),
                Page::Settings => self.settings_page(ui, p),
            });

        let question = self.engine.state.lock().unwrap().podcast_question.clone();
        if let Some(q) = question {
            self.podcast_modal(ui, p, q);
        }
        if self.engine.state.lock().unwrap().busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

// ---------------------------------------------------------------- widgets

fn card<R>(ui: &mut egui::Ui, p: Pal, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn primary(ui: &mut egui::Ui, p: Pal, enabled: bool, glyph: &str, text: &str) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(format!("{glyph}  {text}")).color(Color32::WHITE).strong())
            .fill(p.accent)
            .corner_radius(CornerRadius::same(8)),
    )
}

fn secondary(ui: &mut egui::Ui, enabled: bool, glyph: &str, text: &str) -> egui::Response {
    let label = if glyph.is_empty() { text.to_string() } else { format!("{glyph}  {text}") };
    ui.add_enabled(enabled, egui::Button::new(label))
}

fn danger(ui: &mut egui::Ui, p: Pal, enabled: bool, glyph: &str, text: &str) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(format!("{glyph}  {text}")).color(Color32::WHITE).strong()).fill(p.danger),
    )
}

/// Round tinted badge with an icon in the middle.
fn icon_badge(ui: &mut egui::Ui, p: Pal, glyph: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter().circle_filled(rect.center(), size / 2.0, p.accent_soft);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(size * 0.5), p.accent);
}

/// iOS-style switch.
fn switch(ui: &mut egui::Ui, p: Pal, on: &mut bool) -> egui::Response {
    let size = Vec2::new(38.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let bg = if *on { p.accent } else { p.muted.gamma_multiply(0.45) };
    ui.painter().rect_filled(rect, CornerRadius::same(11), bg);
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 9.0, Color32::WHITE);
    resp
}

/// A settings row: title + description on the left, switch on the right.
fn toggle_row(ui: &mut egui::Ui, p: Pal, value: &mut bool, title: &str, desc: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width(ui.available_width() - 56.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(title).color(p.text));
            if !desc.is_empty() {
                ui.label(RichText::new(desc).small().color(p.muted));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            changed = switch(ui, p, value).changed();
        });
    });
    changed
}

fn section_title(ui: &mut egui::Ui, p: Pal, glyph: &str, title: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(glyph).size(17.0).color(p.accent));
        ui.label(RichText::new(title).size(15.0).strong().color(p.text));
    });
    ui.add_space(4.0);
}

fn page_header(ui: &mut egui::Ui, p: Pal, title: &str, subtitle: &str) {
    ui.label(RichText::new(title).size(24.0).strong().color(p.text));
    ui.label(RichText::new(subtitle).color(p.muted));
    ui.add_space(14.0);
}

// ---------------------------------------------------------------- sidebar

impl App {
    fn sidebar(&mut self, ui: &mut egui::Ui, p: Pal) {
        let (ipod, busy, ejecting, library_count) = {
            let s = self.engine.state.lock().unwrap();
            (s.ipod.clone(), s.busy, s.ejecting, s.library.as_ref().map(|l| l.len()))
        };
        egui::Panel::bottom("device")
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.sidebar))
            .show(ui, |ui| {
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.device_card(ui, p, ipod.as_ref(), busy, ejecting);
                    });
            });
        ui.horizontal(|ui| {
            if let Some(logo) = &self.logo {
                ui.add(egui::Image::new(logo).fit_to_exact_size(Vec2::splat(30.0)).corner_radius(7));
            }
            ui.label(RichText::new("iSync").size(20.0).strong().color(p.text));
        });
        ui.add_space(18.0);

        let busy_tag = busy.then_some("…");
        let lib_tag = library_count.map(|n| n.to_string());
        let items = [
            (Page::Sync, icon::ARROWS_CLOCKWISE, "Sincronizar", busy_tag.map(String::from)),
            (Page::Library, icon::MUSIC_NOTES, "Biblioteca", lib_tag),
            (Page::Settings, icon::GEAR_SIX, "Configurações", None),
        ];
        for (page, glyph, label, tag) in items {
            let selected = self.page == page;
            let enabled = page != Page::Library || ipod.is_some();
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
            let resp = resp.on_hover_cursor(if enabled { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default });
            if selected {
                ui.painter().rect_filled(rect, CornerRadius::same(8), p.accent_soft);
            } else if resp.hovered() && enabled {
                ui.painter().rect_filled(rect, CornerRadius::same(8), p.hover);
            }
            let color = if selected { p.accent } else if enabled { p.text } else { p.muted };
            ui.painter().text(rect.left_center() + Vec2::new(12.0, 0.0), Align2::LEFT_CENTER, glyph, FontId::proportional(17.0), color);
            ui.painter().text(rect.left_center() + Vec2::new(38.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(14.0), color);
            if let Some(tag) = tag {
                ui.painter().text(rect.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, tag, FontId::proportional(12.0), p.muted);
            }
            if resp.clicked() && enabled {
                self.go(page);
            }
            ui.add_space(2.0);
        }

    }

    fn device_card(&mut self, ui: &mut egui::Ui, p: Pal, ipod: Option<&IpodView>, busy: bool, ejecting: bool) {
        match ipod {
            Some(i) => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::DEVICE_MOBILE).size(26.0).color(if i.supported { p.accent } else { p.danger }));
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add(egui::Label::new(RichText::new(&i.name).strong().color(p.text)).truncate());
                        ui.label(RichText::new(&i.model).small().color(p.muted));
                    });
                });
                let used = 1.0 - i.free as f32 / i.total.max(1) as f32;
                let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), Sense::hover());
                ui.painter().rect_filled(rect, CornerRadius::same(3), p.border);
                let mut fill = rect;
                fill.set_width(rect.width() * used.clamp(0.02, 1.0));
                ui.painter().rect_filled(fill, CornerRadius::same(3), p.accent);
                ui.label(
                    RichText::new(format!("{} livres de {}", human_bytes(i.free), human_bytes(i.total)))
                        .small()
                        .color(p.muted),
                );
                if !i.supported {
                    ui.label(RichText::new(format!("{} Modelo não suportado", icon::WARNING_CIRCLE)).small().color(p.danger));
                }
                let label = if ejecting { "Ejetando…" } else { "Ejetar" };
                let w = ui.available_width();
                if ui
                    .add_enabled(!busy && !ejecting, egui::Button::new(format!("{}  {label}", icon::EJECT)).min_size(Vec2::new(w, 28.0)))
                    .on_hover_text("Ejetar o iPod com segurança")
                    .clicked()
                {
                    self.engine.eject_ipod();
                }
            }
            None => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::PLUGS).size(24.0).color(p.muted));
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new("Nenhum iPod").strong().color(p.text));
                        ui.label(RichText::new("Conecte via USB").small().color(p.muted));
                    });
                });
            }
        }
    }
}

// ---------------------------------------------------------------- sync page

impl App {
    fn sync_page(&mut self, ui: &mut egui::Ui, p: Pal, hovering: bool) {
        let (prompt, cd, busy, has_activity) = {
            let s = self.engine.state.lock().unwrap();
            (s.cd_prompt().cloned(), s.cd.clone(), s.busy, !s.jobs.is_empty() || !s.message.is_empty())
        };
        ui.horizontal(|ui| {
            ui.vertical(|ui| page_header(ui, p, "Sincronizar", "Envie músicas e podcasts para o iPod"));
            if prompt.is_none() {
                if let Some(cd) = &cd {
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if secondary(ui, !busy, icon::VINYL_RECORD, &format!("Importar “{}”", cd.name)).clicked() {
                            self.engine.import_cd(cd.clone());
                        }
                    });
                }
            }
        });

        if let Some(cd) = &prompt {
            self.cd_card(ui, p, cd, busy);
            ui.add_space(12.0);
        }
        let zone_h = if has_activity { 150.0 } else { (ui.available_height() - 40.0).clamp(180.0, 340.0) };
        self.drop_zone(ui, p, hovering, zone_h);
        ui.add_space(12.0);
        if has_activity {
            self.activity(ui, p);
        } else {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::INFO).color(p.muted));
                ui.label(
                    RichText::new("Com a janela fechada, o iSync continua na barra de menus: arraste arquivos para o ícone.")
                        .small()
                        .color(p.muted),
                );
            });
        }
    }

    fn cd_card(&mut self, ui: &mut egui::Ui, p: Pal, cd: &AudioCd, busy: bool) {
        card(ui, p, |ui| {
            ui.horizontal(|ui| {
                icon_badge(ui, p, icon::VINYL_RECORD, 48.0);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(RichText::new("CD de áudio detectado").strong().size(15.0).color(p.text));
                    ui.label(RichText::new(format!("“{}” — importar as faixas para o iPod?", cd.name)).color(p.muted));
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        if primary(ui, p, !busy, icon::DOWNLOAD_SIMPLE, "Importar CD").clicked() {
                            self.engine.import_cd(cd.clone());
                        }
                        if secondary(ui, true, "", "Agora não").clicked() {
                            self.engine.answer_cd(cd);
                        }
                        ui.add_space(8.0);
                        if switch(ui, p, &mut self.settings.eject_cd_after_import).changed() {
                            self.save_settings();
                        }
                        ui.label(RichText::new("Ejetar ao terminar").small().color(p.muted));
                    });
                });
            });
        });
    }

    fn drop_zone(&mut self, ui: &mut egui::Ui, p: Pal, hovering: bool, height: f32) {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
        let hot = hovering || resp.hovered();
        let painter = ui.painter_at(rect.expand(2.0));
        let bg = if hovering { p.accent_soft } else { p.card };
        painter.rect_filled(rect, CornerRadius::same(16), bg);
        let color = if hot { p.accent } else { p.muted.gamma_multiply(0.55) };
        // Dashed straight edges joined by solid rounded corners.
        let r = rect.shrink(1.0);
        let rad = 16.0;
        let edges = [
            (r.left_top() + Vec2::new(rad, 0.0), r.right_top() - Vec2::new(rad, 0.0)),
            (r.right_top() + Vec2::new(0.0, rad), r.right_bottom() - Vec2::new(0.0, rad)),
            (r.right_bottom() - Vec2::new(rad, 0.0), r.left_bottom() + Vec2::new(rad, 0.0)),
            (r.left_bottom() - Vec2::new(0.0, rad), r.left_top() + Vec2::new(0.0, rad)),
        ];
        for (a, b) in edges {
            painter.extend(egui::Shape::dashed_line(&[a, b], Stroke::new(1.6, color), 8.0, 6.0));
        }
        use std::f32::consts::{FRAC_PI_2, PI};
        for (c, start) in [
            (r.left_top() + Vec2::splat(rad), PI),
            (r.right_top() + Vec2::new(-rad, rad), -FRAC_PI_2),
            (r.right_bottom() - Vec2::splat(rad), 0.0),
            (r.left_bottom() + Vec2::new(rad, -rad), FRAC_PI_2),
        ] {
            let arc: Vec<egui::Pos2> = (0..=8)
                .map(|i| {
                    let a = start + i as f32 / 8.0 * FRAC_PI_2;
                    c + rad * Vec2::new(a.cos(), a.sin())
                })
                .collect();
            painter.add(egui::Shape::line(arc, Stroke::new(1.6, color)));
        }

        let c = rect.center();
        let compact = height < 170.0;
        let badge = if compact { 44.0 } else { 64.0 };
        let top = if compact { c.y - 30.0 } else { c.y - 48.0 };
        painter.circle_filled(egui::pos2(c.x, top), badge / 2.0, p.accent_soft);
        painter.text(egui::pos2(c.x, top), Align2::CENTER_CENTER, icon::UPLOAD_SIMPLE, FontId::proportional(badge * 0.48), p.accent);
        let title = if hovering { "Solte para enviar ao iPod" } else { "Arraste músicas, podcasts ou pastas" };
        painter.text(egui::pos2(c.x, top + badge / 2.0 + 18.0), Align2::CENTER_CENTER, title, FontId::proportional(17.0), p.text);
        painter.text(
            egui::pos2(c.x, top + badge / 2.0 + 40.0),
            Align2::CENTER_CENTER,
            "ou clique para escolher arquivos  ·  MP3, AAC, FLAC, WAV, OGG…",
            FontId::proportional(12.5),
            p.muted,
        );
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            if let Some(files) = rfd::FileDialog::new()
                .set_title("Escolha músicas para sincronizar")
                .add_filter("Áudio", crate::media::AUDIO_EXTENSIONS)
                .pick_files()
            {
                self.engine.sync_files(files);
            }
        }
    }

    fn activity(&mut self, ui: &mut egui::Ui, p: Pal) {
        let (jobs, message, busy, cancelling, (done, total)) = {
            let s = self.engine.state.lock().unwrap();
            (s.jobs.clone(), s.message.clone(), s.busy, s.cancelling, s.progress())
        };
        card(ui, p, |ui| {
            ui.horizontal(|ui| {
                if busy {
                    ui.add(egui::Spinner::new().size(16.0).color(p.accent));
                } else if message.starts_with("Erro") {
                    ui.label(RichText::new(icon::WARNING_CIRCLE).size(17.0).color(p.danger));
                } else {
                    ui.label(RichText::new(icon::CHECK_CIRCLE).size(17.0).color(p.green));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if busy {
                        let label = if cancelling { "Cancelando…" } else { "Cancelar" };
                        if danger(ui, p, !cancelling, icon::X_CIRCLE, label)
                            .on_hover_text("Interrompe a cópia; as músicas já copiadas são mantidas")
                            .clicked()
                        {
                            self.engine.cancel();
                        }
                    } else if secondary(ui, true, icon::BROOM, "Limpar").clicked() {
                        self.engine.clear_finished();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let color = if message.starts_with("Erro") { p.danger } else { p.text };
                        ui.add(egui::Label::new(RichText::new(&message).strong().color(color)).truncate());
                    });
                });
            });
            if total > 0 {
                ui.add_space(2.0);
                let frac = done as f32 / total as f32;
                let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), Sense::hover());
                ui.painter().rect_filled(rect, CornerRadius::same(3), p.border);
                let mut fill = rect;
                fill.set_width(rect.width() * frac);
                ui.painter().rect_filled(fill, CornerRadius::same(3), p.accent);
                ui.label(RichText::new(format!("{done} de {total}")).small().color(p.muted));
            }
            ui.add_space(2.0);
            egui::ScrollArea::vertical().auto_shrink([false, true]).max_height(ui.available_height()).show(ui, |ui| {
                for j in &jobs {
                    let (glyph, color, detail) = match &j.status {
                        JobStatus::Waiting => (icon::CLOCK, p.muted, String::new()),
                        JobStatus::Working(w) => (icon::CIRCLE_NOTCH, p.accent, w.to_string()),
                        JobStatus::Done => (icon::CHECK_CIRCLE, p.green, String::new()),
                        JobStatus::Skipped(r) => (icon::SKIP_FORWARD, p.muted, r.clone()),
                        JobStatus::Failed(e) => (icon::WARNING_CIRCLE, p.danger, e.clone()),
                        JobStatus::Cancelled => (icon::PROHIBIT, p.muted, "cancelado".to_string()),
                    };
                    ui.horizontal(|ui| {
                        if matches!(j.status, JobStatus::Working(_)) {
                            ui.add(egui::Spinner::new().size(14.0).color(p.accent));
                        } else {
                            ui.label(RichText::new(glyph).size(15.0).color(color));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !detail.is_empty() {
                                ui.add(egui::Label::new(RichText::new(detail).small().color(color)).truncate());
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(RichText::new(&j.label).color(p.text)).truncate());
                            });
                        });
                    });
                }
            });
        });
    }

    fn podcast_modal(&mut self, ui: &mut egui::Ui, p: Pal, mut q: PodcastQuestion) {
        let mut answer: Option<Option<HashSet<PathBuf>>> = None;
        let mut changed = false;
        egui::Modal::new(egui::Id::unique("podcast-question")).show(ui.ctx(), |ui| {
            ui.set_width(440.0);
            ui.horizontal(|ui| {
                icon_badge(ui, p, icon::MICROPHONE_STAGE, 40.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new("Esses áudios são podcasts?").strong().size(16.0).color(p.text));
                    ui.label(
                        RichText::new(format!(
                            "{} arquivo(s) têm mais de {} minutos. Podcasts aparecem no menu Podcasts do iPod, lembram onde você parou e ficam fora do modo aleatório.",
                            q.files.len(),
                            self.settings.podcast_minutes
                        ))
                        .small()
                        .color(p.muted),
                    );
                });
            });
            ui.add_space(8.0);
            egui::Frame::new().fill(p.bg).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    for (_, name, secs, mark) in q.files.iter_mut() {
                        ui.horizontal(|ui| {
                            changed |= ui.checkbox(mark, "").changed();
                            ui.label(RichText::new(icon::FILE_AUDIO).color(p.muted));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(human_duration(*secs)).small().color(p.muted));
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(egui::Label::new(RichText::new(name.as_str()).color(p.text)).truncate());
                                });
                            });
                        });
                    }
                });
            });
            ui.label(RichText::new("Marque os que são podcasts; os demais serão enviados como músicas.").small().color(p.muted));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let marked: HashSet<PathBuf> = q.files.iter().filter(|f| f.3).map(|f| f.0.clone()).collect();
                if primary(ui, p, true, icon::CHECK, &format!("Sincronizar ({} como podcast)", marked.len())).clicked() {
                    answer = Some(Some(marked));
                }
                if secondary(ui, true, icon::MUSIC_NOTE, "Todos são músicas").clicked() {
                    answer = Some(Some(HashSet::new()));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if secondary(ui, true, "", "Cancelar").clicked() {
                        answer = Some(None);
                    }
                });
            });
        });
        if let Some(a) = answer {
            self.engine.answer_podcasts(a);
        } else if changed {
            self.engine.state.lock().unwrap().podcast_question = Some(q);
        }
    }
}

// ---------------------------------------------------------------- library

impl App {
    fn library_page(&mut self, ui: &mut egui::Ui, p: Pal) {
        let (library, loading, busy, message) = {
            let s = self.engine.state.lock().unwrap();
            (s.library.clone(), s.library_loading, s.busy, s.message.clone())
        };
        page_header(ui, p, "Biblioteca", "Músicas e podcasts que estão no iPod");
        let Some(mut tracks) = library else {
            card(ui, p, |ui| {
                ui.horizontal(|ui| {
                    if loading {
                        ui.add(egui::Spinner::new().color(p.accent));
                        ui.label("Lendo o iPod…");
                    } else {
                        ui.label(RichText::new(icon::PLUGS).color(p.muted));
                        ui.label(RichText::new("Conecte um iPod para ver a biblioteca.").color(p.muted));
                    }
                });
            });
            return;
        };
        tracks.sort_by(|a, b| {
            let k = |t: &TrackInfo| {
                let artist = if t.album_artist.is_empty() { &t.artist } else { &t.album_artist };
                (t.podcast, fold(artist), fold(&t.album), t.disc_number, t.track_number, t.release_date, fold(&t.title))
            };
            k(a).cmp(&k(b))
        });
        let ids: HashSet<u64> = tracks.iter().map(|t| t.dbid).collect();
        self.selected.retain(|id| ids.contains(id));
        let n_pod = tracks.iter().filter(|t| t.podcast).count();
        let n_music = tracks.len() - n_pod;

        // toolbar
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(format!("{}  Buscar título, artista ou álbum", icon::MAGNIFYING_GLASS))
                    .desired_width(230.0)
                    .margin(Margin::symmetric(10, 6)),
            );
            ui.add_space(4.0);
            egui::Frame::new().fill(p.sidebar).corner_radius(CornerRadius::same(9)).inner_margin(Margin::same(3)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (f, label) in [
                    (Filter::All, format!("Tudo  {}", tracks.len())),
                    (Filter::Music, format!("{}  Músicas  {n_music}", icon::MUSIC_NOTE)),
                    (Filter::Podcasts, format!("{}  Podcasts  {n_pod}", icon::MICROPHONE_STAGE)),
                ] {
                    let on = self.filter == f;
                    let text = RichText::new(label).size(12.5).color(if on { p.text } else { p.muted });
                    let b = egui::Button::new(text).fill(if on { p.card } else { Color32::TRANSPARENT }).corner_radius(CornerRadius::same(7));
                    if ui.add(b).clicked() {
                        self.filter = f;
                    }
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if loading {
                    ui.add(egui::Spinner::new().color(p.accent));
                } else if ui.button(icon::ARROWS_CLOCKWISE).on_hover_text("Recarregar").clicked() {
                    self.engine.load_library();
                }
            });
        });
        ui.add_space(6.0);

        let needle = fold(&self.search);
        let visible: Vec<&TrackInfo> = tracks
            .iter()
            .filter(|t| match self.filter {
                Filter::All => true,
                Filter::Music => !t.podcast,
                Filter::Podcasts => t.podcast,
            })
            .filter(|t| {
                needle.is_empty() || [&t.title, &t.artist, &t.album, &t.album_artist].iter().any(|f| fold(f).contains(&needle))
            })
            .collect();

        // selection bar
        ui.horizontal(|ui| {
            let mut all = !visible.is_empty() && visible.iter().all(|t| self.selected.contains(&t.dbid));
            if ui.checkbox(&mut all, RichText::new("Selecionar todas").color(p.text)).changed() {
                for t in &visible {
                    if all {
                        self.selected.insert(t.dbid);
                    } else {
                        self.selected.remove(&t.dbid);
                    }
                }
            }
            let n = self.selected.len();
            if n > 0 {
                ui.label(RichText::new(format!("{n} selecionada(s)")).small().color(p.muted));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if danger(ui, p, n > 0 && !busy, icon::TRASH, &format!("Excluir ({n})")).clicked() {
                    self.confirm_delete = true;
                }
                if n > 0 && secondary(ui, true, "", "Limpar seleção").clicked() {
                    self.selected.clear();
                }
            });
        });
        if busy || !message.is_empty() {
            ui.horizontal(|ui| {
                if busy {
                    ui.add(egui::Spinner::new().size(13.0).color(p.accent));
                }
                let color = if message.starts_with("Erro") { p.danger } else { p.muted };
                ui.label(RichText::new(message).small().color(color));
            });
        }
        ui.add_space(4.0);

        egui::Frame::new()
            .fill(p.card)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if visible.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(icon::MUSIC_NOTES).size(30.0).color(p.muted));
                        ui.label(RichText::new("Nada por aqui").color(p.muted));
                    });
                    ui.add_space(ui.available_height().max(0.0));
                    return;
                }
                let row_h = 46.0;
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, visible.len(), |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for t in &visible[range] {
                        self.library_row(ui, p, t, row_h);
                    }
                });
            });

        if self.confirm_delete {
            self.delete_modal(ui, p);
        }
    }

    fn library_row(&mut self, ui: &mut egui::Ui, p: Pal, t: &TrackInfo, row_h: f32) {
        let selected = self.selected.contains(&t.dbid);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if selected {
            ui.painter().rect_filled(rect, CornerRadius::same(9), p.accent_soft);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(9), p.hover);
        }
        let painter = ui.painter_at(rect);
        // check box
        let cb = egui::Rect::from_center_size(rect.left_center() + Vec2::new(20.0, 0.0), Vec2::splat(16.0));
        if selected {
            painter.rect_filled(cb, CornerRadius::same(4), p.accent);
            painter.text(cb.center(), Align2::CENTER_CENTER, icon::CHECK, FontId::proportional(12.0), Color32::WHITE);
        } else {
            painter.rect_stroke(cb, CornerRadius::same(4), Stroke::new(1.3, p.muted), egui::StrokeKind::Inside);
        }
        // type icon
        let glyph = if t.podcast { icon::MICROPHONE_STAGE } else { icon::MUSIC_NOTE };
        let ic = rect.left_center() + Vec2::new(54.0, 0.0);
        painter.circle_filled(ic, 15.0, if t.podcast { p.accent_soft } else { p.sidebar });
        painter.text(ic, Align2::CENTER_CENTER, glyph, FontId::proportional(15.0), if t.podcast { p.accent } else { p.muted });
        // text, clipped before the duration column
        let x = rect.left() + 80.0;
        let right = rect.right() - 12.0;
        painter.text(
            egui::pos2(right, rect.center().y),
            Align2::RIGHT_CENTER,
            human_duration(t.duration_ms / 1000),
            FontId::proportional(12.0),
            p.muted,
        );
        let clip = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2((right - 64.0).max(x + 40.0), rect.bottom()));
        let text_painter = ui.painter_at(clip);
        text_painter.text(egui::pos2(x, rect.center().y - 8.0), Align2::LEFT_CENTER, &t.title, FontId::proportional(13.5), p.text);
        let sub = if t.podcast { t.album.clone() } else { format!("{} — {}", t.artist, t.album) };
        text_painter.text(egui::pos2(x, rect.center().y + 9.0), Align2::LEFT_CENTER, sub, FontId::proportional(11.5), p.muted);

        if resp.clicked() {
            if selected {
                self.selected.remove(&t.dbid);
            } else {
                self.selected.insert(t.dbid);
            }
        }
    }

    fn delete_modal(&mut self, ui: &mut egui::Ui, p: Pal) {
        let n = self.selected.len();
        let modal = egui::Modal::new(egui::Id::unique("confirm-delete")).show(ui.ctx(), |ui| {
            ui.set_width(360.0);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 20.0, p.danger.gamma_multiply(0.15));
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon::TRASH, FontId::proportional(20.0), p.danger);
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("Excluir {n} item(ns) do iPod?")).strong().size(16.0).color(p.text));
                    ui.label(
                        RichText::new("Os arquivos serão apagados do iPod. Isso não pode ser desfeito — os arquivos no seu computador não são afetados.")
                            .small()
                            .color(p.muted),
                    );
                });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if danger(ui, p, true, icon::TRASH, "Excluir").clicked() {
                    self.engine.delete_tracks(std::mem::take(&mut self.selected));
                    self.confirm_delete = false;
                }
                if secondary(ui, true, "", "Cancelar").clicked() {
                    self.confirm_delete = false;
                }
            });
        });
        if modal.should_close() {
            self.confirm_delete = false;
        }
    }
}

// ---------------------------------------------------------------- settings

impl App {
    fn settings_page(&mut self, ui: &mut egui::Ui, p: Pal) {
        page_header(ui, p, "Configurações", "Formato, automações e preferências");
        let mut changed = false;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            card(ui, p, |ui| {
                section_title(ui, p, icon::SLIDERS, "Formato de sincronização");
                egui::ComboBox::from_id_salt("format")
                    .width(300.0)
                    .selected_text(self.settings.format.label())
                    .show_ui(ui, |ui| {
                        for f in FormatKind::ALL {
                            changed |= ui.selectable_value(&mut self.settings.format, f, f.label()).changed();
                        }
                    });
                if self.settings.format.has_bitrate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Qualidade").color(p.text));
                        egui::Frame::new().fill(p.sidebar).corner_radius(CornerRadius::same(9)).inner_margin(Margin::same(3)).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for kbps in [128u32, 192, 256, 320] {
                                let on = self.settings.bitrate_kbps == kbps;
                                let b = egui::Button::new(RichText::new(format!("{kbps} kbps")).size(12.5).color(if on { p.text } else { p.muted }))
                                    .fill(if on { p.card } else { Color32::TRANSPARENT });
                                if ui.add(b).clicked() {
                                    self.settings.bitrate_kbps = kbps;
                                    changed = true;
                                }
                            }
                        });
                    });
                }
                ui.label(
                    RichText::new(match self.settings.format {
                        FormatKind::Aac => "Recomendado: ótimo som e arquivos pequenos. Arquivos AAC existentes não são recodificados.",
                        FormatKind::Mp3 => "Compatível com todos os iPods. Arquivos MP3 existentes são copiados sem recodificar.",
                        FormatKind::Alac => "Qualidade de CD, arquivos ~5× maiores. iPods sem suporte recebem AAC.",
                        FormatKind::Original => "MP3/AAC/ALAC/WAV/AIFF são copiados como estão; FLAC, OGG, Opus etc. viram AAC.",
                    })
                    .small()
                    .color(p.muted),
                );
            });
            ui.add_space(12.0);

            card(ui, p, |ui| {
                section_title(ui, p, icon::MICROPHONE_STAGE, "Podcasts");
                changed |= toggle_row(
                    ui,
                    p,
                    &mut self.settings.ask_podcast,
                    "Perguntar se áudios longos são podcasts",
                    "Podcasts vão para o menu Podcasts, lembram a posição e ficam fora do aleatório.",
                );
                if self.settings.ask_podcast {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Considerar longo a partir de").color(p.text));
                        changed |= ui
                            .add(egui::DragValue::new(&mut self.settings.podcast_minutes).range(1..=180).suffix(" min"))
                            .changed();
                    });
                }
                ui.separator();
                ui.label(RichText::new("Formato dos podcasts").color(p.text));
                egui::Frame::new().fill(p.sidebar).corner_radius(CornerRadius::same(9)).inner_margin(Margin::same(3)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (kbps, label) in [(48u32, "48 kbps"), (64, "64 kbps"), (96, "96 kbps"), (128, "128 kbps"), (0, "Igual às músicas")] {
                            let on = self.settings.podcast_bitrate == kbps;
                            let b = egui::Button::new(RichText::new(label).size(12.5).color(if on { p.text } else { p.muted }))
                                .fill(if on { p.card } else { Color32::TRANSPARENT });
                            if ui.add(b).clicked() {
                                self.settings.podcast_bitrate = kbps;
                                changed = true;
                            }
                        }
                    });
                });
                if self.settings.podcast_bitrate > 0 {
                    changed |= toggle_row(
                        ui,
                        p,
                        &mut self.settings.podcast_mono,
                        "Mono",
                        "Recomendado para voz: mesma qualidade percebida com metade do tamanho.",
                    );
                    let mb_hour = self.settings.podcast_bitrate as f32 * 0.45;
                    ui.label(
                        RichText::new(format!(
                            "AAC {} kbps{} · cerca de {:.0} MB por hora. Episódios MP3/AAC que já são leves são copiados sem recodificar.",
                            self.settings.podcast_bitrate,
                            if self.settings.podcast_mono { " mono" } else { "" },
                            mb_hour
                        ))
                        .small()
                        .color(p.muted),
                    );
                } else {
                    ui.label(
                        RichText::new("Podcasts usam o mesmo formato e qualidade das músicas.").small().color(p.muted),
                    );
                }
            });
            ui.add_space(12.0);

            card(ui, p, |ui| {
                section_title(ui, p, icon::VINYL_RECORD, "CDs de áudio");
                changed |= toggle_row(
                    ui,
                    p,
                    &mut self.settings.auto_import_cd,
                    "Importar CDs automaticamente",
                    "Sempre que um CD for inserido, importa e sincroniza sem perguntar.",
                );
                ui.separator();
                changed |= toggle_row(ui, p, &mut self.settings.eject_cd_after_import, "Ejetar o CD após a cópia", "");
            });
            ui.add_space(12.0);

            card(ui, p, |ui| {
                section_title(ui, p, icon::MAGNIFYING_GLASS, "Metadados");
                changed |= toggle_row(
                    ui,
                    p,
                    &mut self.settings.fetch_online_metadata,
                    "Buscar informações online",
                    "Nomes de faixas de CD e capas faltantes via MusicBrainz / Cover Art Archive. Sem capa, uma é gerada.",
                );
            });
            ui.add_space(12.0);

            card(ui, p, |ui| {
                section_title(ui, p, icon::DEVICE_MOBILE, "iPod");
                changed |= toggle_row(ui, p, &mut self.settings.skip_duplicates, "Pular músicas que já estão no iPod", "");
                ui.separator();
                changed |= toggle_row(ui, p, &mut self.settings.eject_ipod_after_sync, "Ejetar o iPod depois de sincronizar", "");
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Modelo").color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let current = MODEL_KEYS
                            .iter()
                            .find(|(k, _)| *k == self.settings.model_override)
                            .map(|(_, l)| *l)
                            .unwrap_or("Detectar automaticamente");
                        egui::ComboBox::from_id_salt("model").width(250.0).selected_text(current).show_ui(ui, |ui| {
                            for (k, l) in MODEL_KEYS {
                                changed |= ui.selectable_value(&mut self.settings.model_override, k.to_string(), *l).changed();
                            }
                        });
                    });
                });
            });
            ui.add_space(12.0);

            card(ui, p, |ui| {
                section_title(ui, p, icon::BELL, "Geral");
                changed |= toggle_row(ui, p, &mut self.settings.notifications, "Notificações do sistema", "");
                ui.separator();
                let ffmpeg = crate::media::transcode::ffmpeg();
                ui.horizontal(|ui| {
                    let (glyph, color) = if ffmpeg.is_some() { (icon::CHECK_CIRCLE, p.green) } else { (icon::WARNING_CIRCLE, p.danger) };
                    ui.label(RichText::new(glyph).color(color));
                    ui.label(
                        RichText::new(match ffmpeg {
                            Some(path) => format!("ffmpeg: {}", path.display()),
                            None => "ffmpeg não encontrado — instale com: brew install ffmpeg".into(),
                        })
                        .small()
                        .color(p.muted),
                    );
                });
            });
        });
        if changed {
            self.save_settings();
        }
    }
}
