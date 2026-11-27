//! Редактор VoidPanel (`voidpanel gui`): страницы, плитки, тема и сон — с живым превью.
//!
//! Сохраняет в свой конфиг (`~/.config/voidpanel/config.toml`). Демон замечает файл
//! сам, а редактор ещё и просит его перечитать — панель обновляется сразу.
//! Если своего конфига нет, редактор начинает с системного (NixOS), а тема
//! по-прежнему берётся оттуда, пока не выбрана своя.

mod inspector;
mod preview;
mod theme;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{self, Color32, CornerRadius, Id, RichText, Sense, Ui, Vec2, load::SizedTexture};
use image::Rgb;

use self::{
    inspector::{Env, PickImage},
    preview::Preview,
    theme::icon,
};
use crate::{
    config::{Color, Config, ConfigSource, PageConfig, SleepConfig, SpanConfig, Theme, TileConfig},
    control,
    panel::{COLS, KEY_COUNT, KEY_IMAGE_SIZE, SIDE_IMAGE_SIZE, SIDE_TILES, SLOTS, Target},
};

pub fn run(source: ConfigSource) -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("VoidPanel")
            .with_app_id("voidpanel")
            .with_inner_size([1320.0, 820.0])
            .with_min_inner_size([1040.0, 640.0])
            .with_icon(Arc::new(window_icon())),
        ..Default::default()
    };
    eframe::run_native("VoidPanel", options, Box::new(|cc| Ok(Box::new(App::new(cc, source)))))
        .map_err(|e| anyhow::anyhow!("не удалось открыть окно: {e}"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    Keys,
    Theme,
    Sleep,
    Device,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Selection {
    Tile(Target),
    Span(usize),
}

enum Dialog {
    NewPage(String),
    Rename { old: String, new: String },
    Delete(String),
}

/// Что сейчас с демоном (опрос `voidpanel status` раз в пару секунд).
#[derive(Clone, Default)]
struct Status {
    running: bool,
    /// Демон сообщает подробности (новая версия) — иначе знаем только, что жив.
    known: bool,
    panel: bool,
    sleeping: bool,
    page: String,
}

struct App {
    source: ConfigSource,
    /// Редактируемый конфиг. `theme: None` — тема из системного конфига.
    cfg: Config,
    /// Что лежит на диске (TOML) — для «есть несохранённое».
    saved: String,
    system_theme: Option<Theme>,
    section: Section,
    page: String,
    selection: Option<Selection>,
    clipboard: Option<TileConfig>,
    dialog: Option<Dialog>,
    preview: Preview,
    status: Status,
    status_rx: Receiver<Status>,
    pick: Option<(Receiver<Option<PathBuf>>, String, Selection, PickImage)>,
    fonts: Vec<String>,
    #[allow(clippy::type_complexity)]
    fonts_rx: Option<Receiver<(Vec<String>, Vec<(String, Vec<u8>, u32)>)>>,
    sensors: Vec<String>,
    toast: Option<(String, Color32, Instant)>,
    /// Показывать на панели страницу, открытую в редакторе.
    mirror: bool,
    screenshot: Option<(PathBuf, Instant, bool)>,
}

impl App {
    fn new(cc: &eframe::CreationContext, source: ConfigSource) -> Self {
        theme::install(&cc.egui_ctx);
        let (cfg, saved, note) = load(&source);
        let system_theme = source.system_path().and_then(|p| Config::read(p).ok()).and_then(|c| c.theme);
        let page = std::env::var("VOIDPANEL_PAGE").ok().filter(|p| cfg.page.contains_key(p)).unwrap_or_else(|| pick_page(&cfg));
        let base = source.user_path().parent().map(Path::to_path_buf).unwrap_or_default();

        let (fonts_tx, fonts_rx) = mpsc::channel();
        thread::spawn(move || {
            let renderer = crate::text::TextRenderer::new();
            // Запасные шрифты для полей ввода: символы, которых нет во встроенных шрифтах egui.
            let extra = ["DejaVu Sans", "Noto Sans Math", "Noto Sans Symbols", "Noto Sans Symbols 2"]
                .iter()
                .filter_map(|f| renderer.font_data(f).map(|(data, index)| (f.to_string(), data, index)))
                .collect();
            fonts_tx.send((renderer.families(), extra)).ok()
        });

        let mut app = Self {
            preview: Preview::new(&cc.egui_ctx, base),
            status_rx: spawn_status(&cc.egui_ctx),
            source,
            cfg,
            saved,
            system_theme,
            section: section_from_env(),
            page,
            selection: selection_from_env(),
            clipboard: None,
            dialog: None,
            status: Status::default(),
            pick: None,
            fonts: Vec::new(),
            fonts_rx: Some(fonts_rx),
            sensors: crate::widgets::temperature_sensors(),
            toast: None,
            mirror: false,
            screenshot: std::env::var_os("VOIDPANEL_SCREENSHOT").map(|p| (PathBuf::from(p), Instant::now(), false)),
        };
        if let Some(note) = note {
            app.toast(note, theme::WARN);
        }
        app
    }

    fn toast(&mut self, text: impl Into<String>, color: Color32) {
        self.toast = Some((text.into(), color, Instant::now()));
    }

    /// Конфиг, каким его увидит демон: с темой из системы, если своей нет.
    fn effective(&self) -> Config {
        let mut cfg = self.cfg.clone();
        if cfg.theme.is_none() {
            cfg.theme = self.system_theme.clone();
        }
        cfg
    }

    fn current_toml(&self) -> String {
        self.cfg.to_toml().unwrap_or_default()
    }

    fn page_names(&self) -> Vec<String> {
        self.cfg.page.keys().cloned().collect()
    }

    fn save(&mut self) {
        let base = self.source.user_path().parent().map(Path::to_path_buf).unwrap_or_default();
        if let Err(e) = self.effective().validated(&base) {
            self.toast(format!("Не сохранено: {e:#}"), theme::ERR);
            return;
        }
        let toml = self.current_toml();
        match write_atomically(self.source.user_path(), &toml) {
            Ok(()) => {
                self.saved = toml;
                if self.status.running {
                    daemon_command("reload");
                    self.toast("Сохранено — панель обновлена", theme::OK);
                } else {
                    self.toast("Сохранено (демон не запущен — применится при запуске)", theme::OK);
                }
            }
            Err(e) => self.toast(format!("Не удалось записать: {e:#}"), theme::ERR),
        }
    }

    fn revert(&mut self) {
        let (cfg, saved, _) = load(&self.source);
        self.cfg = cfg;
        self.saved = saved;
        if !self.cfg.page.contains_key(&self.page) {
            self.page = pick_page(&self.cfg);
        }
        self.selection = None;
        self.toast("Изменения отменены", theme::TEXT_DIM);
    }

    fn set_page(&mut self, name: String) {
        if self.page != name {
            self.page = name;
            self.selection = None;
            if self.mirror && self.status.running {
                daemon_command(&format!("page {}", self.page));
            }
        }
    }

    // ── Опросы фоновых задач ─────────────────────────────────────────────────

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(s) = self.status_rx.try_recv() {
            self.status = s;
        }
        if let Some(rx) = &self.fonts_rx
            && let Ok((families, extra)) = rx.try_recv()
        {
            self.fonts = families;
            theme::add_fallback_fonts(ctx, &extra);
            self.fonts_rx = None;
        }
        if let Some((rx, page, selection, what)) = &self.pick
            && let Ok(result) = rx.try_recv()
        {
            let (page, selection, what) = (page.clone(), *selection, *what);
            self.pick = None;
            if let Some(path) = result {
                self.apply_picked(&page, selection, what, path);
            }
        }
        let effective = self.effective();
        let toml = effective.to_toml().unwrap_or_default();
        self.preview.update(&effective, &toml);
        self.preview.poll(ctx);
    }

    fn apply_picked(&mut self, page: &str, selection: Selection, what: PickImage, path: PathBuf) {
        let Selection::Tile(target) = selection else { return };
        let Some(page) = self.cfg.page.get_mut(page) else { return };
        let tile = tile_entry(page, target);
        match what {
            PickImage::Tile => tile.image = Some(path),
            PickImage::Rule(i) => {
                if let Some(rule) = tile.when.get_mut(i) {
                    rule.image = Some(path);
                }
            }
        }
    }

    fn start_pick(&mut self, what: PickImage) {
        let Some(selection) = self.selection else { return };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let file = rfd::FileDialog::new()
                .set_title("Картинка для плитки")
                .add_filter("Картинки", &["png", "jpg", "jpeg", "gif", "webp", "bmp"])
                .pick_file();
            tx.send(file).ok();
        });
        self.pick = Some((rx, self.page.clone(), selection, what));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            self.save();
        }

        let bar = |margin: egui::Margin| egui::Frame::NONE.fill(theme::BG_SIDE).inner_margin(margin);
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(216.0)
            .frame(bar(egui::Margin::symmetric(12, 14)))
            .show(ui, |ui| self.sidebar(ui));
        egui::Panel::bottom("status")
            .resizable(false)
            .exact_size(44.0)
            .frame(bar(egui::Margin::symmetric(14, 0)))
            .show(ui, |ui| self.bottom_bar(ui));
        if self.section == Section::Keys {
            // На узком окне (тайлинг, полэкрана) инспектор уступает место панели.
            let width = (ui.available_width() * 0.45).clamp(360.0, 460.0);
            egui::Panel::right("inspector")
                .resizable(false)
                .exact_size(width)
                .frame(egui::Frame::NONE.fill(theme::BG).inner_margin(egui::Margin { left: 4, right: 18, top: 14, bottom: 8 }))
                .show(ui, |ui| self.inspector(ui));
        }
        let central = egui::Frame::NONE.fill(theme::BG).inner_margin(egui::Margin { left: 22, right: 18, top: 14, bottom: 12 });
        egui::CentralPanel::default().frame(central).show(ui, |ui| match self.section {
            Section::Keys => self.keys_section(ui),
            Section::Theme => self.theme_section(ui),
            Section::Sleep => self.sleep_section(ui),
            Section::Device => self.device_section(ui),
        });

        self.dialogs(&ctx);
        self.screenshot(&ctx);
        // Статус демона приходит раз в пару секунд, анимации — по своим кадрам.
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

// ── Каркас ───────────────────────────────────────────────────────────────────

impl App {
    fn sidebar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(RichText::new("VoidPanel").font(egui::FontId::new(18.0, theme::semibold())).color(theme::TEXT_STRONG));
        });
        ui.label(RichText::new("   Mad Dog GK150K").size(12.0).color(theme::TEXT_FAINT));
        ui.add_space(14.0);
        for (section, ic, name) in [
            (Section::Keys, icon::KEYS, "Кнопки"),
            (Section::Theme, icon::PALETTE, "Тема"),
            (Section::Sleep, icon::SLEEP, "Сон"),
            (Section::Device, icon::DEVICE, "Устройство"),
        ] {
            if theme::nav_item(ui, ic, name, self.section == section).clicked() {
                self.section = section;
            }
            ui.add_space(2.0);
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(4.0);
            let (color, text) = match (&self.status.running, self.status.panel) {
                (false, _) => (theme::TEXT_FAINT, "демон не запущен".to_string()),
                (true, _) if !self.status.known => (theme::OK, "демон работает".to_string()),
                (true, false) => (theme::WARN, "панель не подключена".to_string()),
                (true, true) if self.status.sleeping => (theme::OK, "панель спит".to_string()),
                (true, true) => (theme::OK, format!("на панели: {}", self.status.page)),
            };
            theme::status_pill(ui, color, &text);
        });
    }

    fn bottom_bar(&mut self, ui: &mut Ui) {
        let dirty = self.current_toml() != self.saved;
        ui.horizontal_centered(|ui| {
            let path = self.source.user_path().display().to_string().replace(&std::env::var("HOME").unwrap_or_default(), "~");
            ui.label(RichText::new(path).size(12.5).color(theme::TEXT_FAINT));
            if let Some((text, color, at)) = &self.toast {
                if at.elapsed() < Duration::from_secs(6) {
                    ui.add_space(12.0);
                    ui.label(RichText::new(text).size(13.0).color(*color));
                } else {
                    self.toast = None;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let save = ui.add_enabled(dirty, theme::primary_button(format!("{}  Сохранить", icon::SAVE)));
                if save.on_hover_text("Ctrl+S").clicked() {
                    self.save();
                }
                if ui.add_enabled(dirty, egui::Button::new(format!("{}  Отменить", icon::UNDO))).clicked() {
                    self.revert();
                }
                if dirty {
                    ui.label(RichText::new("● есть несохранённое").size(12.5).color(theme::WARN));
                }
                if let Some(err) = &self.preview.error {
                    ui.label(RichText::new(format!("{}  {}", icon::ALERT, shorten(err, 90))).size(12.5).color(theme::ERR))
                        .on_hover_text(err);
                }
            });
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.dialog else { return };
        let names: Vec<String> = self.cfg.page.keys().cloned().collect();
        let mut close = false;
        let mut action: Option<Box<dyn FnOnce(&mut App)>> = None;
        let modal = egui::Modal::new(Id::unique("dialog")).show(ctx, |ui| {
            ui.set_width(360.0);
            match dialog {
                Dialog::NewPage(name) => {
                    ui.heading("Новая страница");
                    let err = page_name_error(name, &names, None);
                    name_input(ui, name, err.as_deref());
                    ui.horizontal(|ui| {
                        if ui.add_enabled(err.is_none(), theme::primary_button("Создать")).clicked() {
                            let name = name.clone();
                            action = Some(Box::new(move |app: &mut App| {
                                app.cfg.page.insert(name.clone(), PageConfig::default());
                                app.set_page(name);
                            }));
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Rename { old, new } => {
                    ui.heading(format!("Переименовать «{old}»"));
                    let err = page_name_error(new, &names, Some(old));
                    name_input(ui, new, err.as_deref());
                    ui.horizontal(|ui| {
                        if ui.add_enabled(err.is_none(), theme::primary_button("Переименовать")).clicked() {
                            let (old, new) = (old.clone(), new.clone());
                            action = Some(Box::new(move |app: &mut App| app.rename_page(&old, &new)));
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Delete(name) => {
                    ui.heading(format!("Удалить «{name}»?"));
                    theme::hint(ui, "Плитки страницы пропадут, кнопки, ведущие на неё, перестанут переключать страницу.");
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let red = egui::Button::new(RichText::new("Удалить").color(theme::BG)).fill(theme::ERR);
                        if ui.add(red).clicked() {
                            let name = name.clone();
                            action = Some(Box::new(move |app: &mut App| app.delete_page(&name)));
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                }
            }
        });
        if close || modal.should_close() {
            self.dialog = None;
        }
        if let Some(a) = action {
            a(self);
        }
    }

    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, started, requested)) = &mut self.screenshot else { return };
        if *requested || started.elapsed() < Duration::from_millis(2500) {
            return;
        }
        *requested = true;
        let (path, ctx2) = (path.clone(), ctx.clone());
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
            let [w, h] = img.size;
            let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, rgba) {
                buf.save(&path).ok();
            }
            ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
        })));
    }
}

// ── Кнопки: страницы, макет панели, инспектор ───────────────────────────────

impl App {
    fn keys_section(&mut self, ui: &mut Ui) {
        theme::page_header(ui, icon::KEYS, "Кнопки", "Нажми на кнопку или плитку экранчика, чтобы настроить. Правая кнопка мыши — меню.");
        self.pages_bar(ui);
        ui.add_space(10.0);
        self.panel_view(ui, true);
        ui.add_space(10.0);
        if let Some(err) = &self.preview.error {
            theme::notice(ui, theme::ERR, icon::ALERT, err);
        } else if !self.source.user_path().exists() && self.source.system_path().is_some() {
            theme::notice(
                ui,
                theme::WARN,
                icon::INFO,
                "Сейчас панель работает по системному конфигу из NixOS. После сохранения она перейдёт на твой файл; тема — по-прежнему из системы, пока на вкладке «Тема» не выбрана своя.",
            );
        }
    }

    fn pages_bar(&mut self, ui: &mut Ui) {
        let names = self.page_names();
        let start = self.cfg.start_page.clone();
        let sleep = self.cfg.sleep.as_ref().map(|s| s.page.clone());
        ui.horizontal_wrapped(|ui| {
            for name in names {
                let mut label = name.clone();
                if name == start {
                    label = format!("{} {label}", icon::STAR);
                }
                if sleep.as_deref() == Some(name.as_str()) {
                    label = format!("{} {label}", icon::MOON);
                }
                let r = ui.selectable_label(self.page == name, label);
                if r.clicked() {
                    self.set_page(name.clone());
                }
                r.context_menu(|ui| {
                    if ui.button("Переименовать").clicked() {
                        self.dialog = Some(Dialog::Rename { old: name.clone(), new: name.clone() });
                        ui.close();
                    }
                    if ui.add_enabled(name != start, egui::Button::new("Сделать стартовой")).clicked() {
                        self.cfg.start_page = name.clone();
                        ui.close();
                    }
                    if ui.add_enabled(self.cfg.page.len() > 1, egui::Button::new("Удалить")).clicked() {
                        self.dialog = Some(Dialog::Delete(name.clone()));
                        ui.close();
                    }
                });
            }
            if ui.button(format!("{} Страница", icon::PLUS)).clicked() {
                self.dialog = Some(Dialog::NewPage(String::new()));
            }
        });
        theme::hint(ui, &format!("{} — стартовая страница, {} — страница сна. Меню страницы — правой кнопкой.", icon::STAR, icon::MOON));
    }

    /// Макет панели: 5×3 кнопок и экранчик справа, в том виде, как их нарисует демон.
    fn panel_view(&mut self, ui: &mut Ui, interactive: bool) {
        const GAP: f32 = 14.0;
        const PAD: f32 = 20.0;
        let key = KEY_IMAGE_SIZE as f32;
        let side = SIDE_IMAGE_SIZE as f32;
        let natural = Vec2::new(PAD * 2.0 + key * COLS as f32 + GAP * (COLS as f32 - 1.0) + GAP * 1.6 + side + 16.0, PAD * 2.0 + key * 3.0 + GAP * 2.0);
        let scale = (ui.available_width() / natural.x).clamp(0.25, 1.5);
        let (body, _) = ui.allocate_exact_size(natural * scale, Sense::hover());
        let page = self.page.clone();
        let spans = span_map(self.cfg.page.get(&page));
        let painter = ui.painter_at(body.intersect(ui.clip_rect()));
        painter.rect(body, CornerRadius::same(18), Color32::from_rgb(0x07, 0x08, 0x0A), egui::Stroke::new(1.0, theme::BORDER), egui::StrokeKind::Inside);

        let k = key * scale;
        let origin = body.min + Vec2::splat(PAD * scale);
        let strip_x = origin.x + (key * COLS as f32 + GAP * (COLS as f32 - 1.0) + GAP * 1.6) * scale;
        let strip = egui::Rect::from_min_size(egui::pos2(strip_x - 8.0 * scale, origin.y - 6.0 * scale), Vec2::new(side * scale + 16.0 * scale, (key * 3.0 + GAP * 2.0 + 12.0) * scale));
        painter.rect_filled(strip, CornerRadius::same(10), Color32::from_rgb(0x03, 0x03, 0x04));

        let mut next_frame: Option<Duration> = None;
        for slot in 0..SLOTS {
            let target = Target::from_slot(slot);
            let rect = match target {
                Target::Key(i) => egui::Rect::from_min_size(
                    origin + Vec2::new(f32::from(i % COLS) * (key + GAP), f32::from(i / COLS) * (key + GAP)) * scale,
                    Vec2::splat(k),
                ),
                Target::Side(t) => egui::Rect::from_min_size(
                    egui::pos2(strip_x, origin.y + (f32::from(t) * (key + GAP) + (key - side) / 2.0) * scale),
                    Vec2::splat(side * scale),
                ),
            };
            let resp = if interactive { ui.interact(rect, Id::unique(("slot", slot)), Sense::click()) } else { ui.interact(rect, Id::unique(("slot-ro", slot)), Sense::hover()) };
            match self.preview.frame(&page, slot) {
                Some((tex, left)) => {
                    egui::Image::from_texture(SizedTexture::new(tex.id(), rect.size())).corner_radius(CornerRadius::same(6)).paint_at(ui, rect);
                    if let Some(left) = left {
                        next_frame = Some(next_frame.map_or(left, |n: Duration| n.min(left)));
                    }
                }
                None => {
                    painter.rect_filled(rect, CornerRadius::same(6), theme::SURFACE);
                }
            }
            if !interactive {
                continue;
            }
            let this = match spans.get(&target) {
                Some(&i) => Selection::Span(i),
                None => Selection::Tile(target),
            };
            let selected = self.selection == Some(this);
            if selected {
                painter.rect_stroke(rect.expand(2.0), CornerRadius::same(8), egui::Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Outside);
            } else if resp.hovered() {
                painter.rect_stroke(rect.expand(1.0), CornerRadius::same(7), egui::Stroke::new(1.5, theme::BORDER_STRONG), egui::StrokeKind::Outside);
            }
            if resp.clicked() {
                self.selection = Some(this);
            }
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            resp.context_menu(|ui| self.tile_menu(ui, target, this));
        }
        if let Some(left) = next_frame {
            ui.ctx().request_repaint_after(left);
        }
    }

    fn tile_menu(&mut self, ui: &mut Ui, target: Target, this: Selection) {
        let page = self.page.clone();
        let Some(cfg_page) = self.cfg.page.get_mut(&page) else { return };
        match this {
            Selection::Tile(_) => {
                let exists = tile_get(cfg_page, target).is_some();
                if ui.add_enabled(exists, egui::Button::new("Копировать")).clicked() {
                    self.clipboard = tile_get(cfg_page, target).cloned();
                    ui.close();
                }
                if ui.add_enabled(self.clipboard.is_some(), egui::Button::new("Вставить")).clicked() {
                    if let Some(mut tile) = self.clipboard.clone() {
                        if matches!(target, Target::Side(_)) {
                            tile.command = None;
                            tile.page = None;
                        }
                        *tile_entry(cfg_page, target) = tile;
                    }
                    self.selection = Some(this);
                    ui.close();
                }
                if ui.add_enabled(exists, egui::Button::new("Очистить")).clicked() {
                    tile_remove(cfg_page, target);
                    ui.close();
                }
                ui.separator();
                if ui.add_enabled(!exists, egui::Button::new("Растяжка отсюда")).clicked() {
                    let span = match target {
                        Target::Key(k) => SpanConfig::new_keys(vec![k]),
                        Target::Side(t) => SpanConfig::new_side(vec![t]),
                    };
                    cfg_page.span.push(span);
                    self.selection = Some(Selection::Span(cfg_page.span.len() - 1));
                    ui.close();
                }
            }
            Selection::Span(i) => {
                if ui.button("Удалить растяжку").clicked() {
                    if i < cfg_page.span.len() {
                        cfg_page.span.remove(i);
                    }
                    self.selection = None;
                    ui.close();
                }
            }
        }
    }

    fn inspector(&mut self, ui: &mut Ui) {
        let pages = self.page_names();
        let theme = self.effective().theme();
        let mut pick = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let Some(selection) = self.selection else {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(icon::KEYS).size(40.0).color(theme::TEXT_FAINT));
                    ui.label(RichText::new("Выбери кнопку на панели").color(theme::TEXT_DIM));
                    theme::hint(ui, "Пустую кнопку тоже: настройки появятся здесь.");
                });
                return;
            };
            let Some(page) = self.cfg.page.get_mut(&self.page) else { return };
            let mut env = Env { pages: &pages, theme: &theme, sensors: &self.sensors, pick: &mut pick };
            match selection {
                Selection::Tile(target) => {
                    // Номера — как в конфиге (key.0 … key.14, side.0 … side.2).
                    let title = match target {
                        Target::Key(k) => format!("Кнопка {k}"),
                        Target::Side(t) => format!("Экранчик, плитка {t}"),
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(title).font(egui::FontId::new(17.0, theme::semibold())).color(theme::TEXT_STRONG));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if tile_get(page, target).is_some() && ui.button(format!("{} Очистить", icon::DELETE)).clicked() {
                                tile_remove(page, target);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    let mut tile = tile_get(page, target).cloned().unwrap_or_default();
                    inspector::tile(ui, &mut tile, target, &mut env);
                    if is_empty(&tile) {
                        tile_remove(page, target);
                    } else {
                        *tile_entry(page, target) = tile;
                    }
                }
                Selection::Span(i) => {
                    let Some(span) = page.span.get_mut(i) else {
                        self.selection = None;
                        return;
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Растяжка").font(egui::FontId::new(17.0, theme::semibold())).color(theme::TEXT_STRONG));
                    });
                    ui.add_space(6.0);
                    inspector::span(ui, span, i, &mut env);
                    if ui.button(format!("{} Удалить растяжку", icon::DELETE)).clicked() {
                        page.span.remove(i);
                        self.selection = None;
                    }
                }
            }
        });
        if let Some(what) = pick {
            self.start_pick(what);
        }
    }

    fn rename_page(&mut self, old: &str, new: &str) {
        let Some(page) = self.cfg.page.remove(old) else { return };
        self.cfg.page.insert(new.to_string(), page);
        let fix = |p: &mut Option<String>| {
            if p.as_deref() == Some(old) {
                *p = Some(new.to_string());
            }
        };
        if self.cfg.start_page == old {
            self.cfg.start_page = new.to_string();
        }
        if let Some(sleep) = &mut self.cfg.sleep
            && sleep.page == old
        {
            sleep.page = new.to_string();
        }
        for page in self.cfg.page.values_mut() {
            page.key.values_mut().chain(page.side.values_mut()).for_each(|t| fix(&mut t.page));
            page.span.iter_mut().for_each(|s| fix(&mut s.page));
        }
        if self.page == old {
            self.page = new.to_string();
        }
    }

    fn delete_page(&mut self, name: &str) {
        if self.cfg.page.len() <= 1 {
            return;
        }
        self.cfg.page.remove(name);
        let first = self.cfg.page.keys().next().cloned().unwrap_or_default();
        if self.cfg.start_page == name {
            self.cfg.start_page = first.clone();
        }
        if self.cfg.sleep.as_ref().is_some_and(|s| s.page == name) {
            self.cfg.sleep = None;
        }
        for page in self.cfg.page.values_mut() {
            for t in page.key.values_mut() {
                if t.page.as_deref() == Some(name) {
                    t.page = None;
                }
            }
            for s in &mut page.span {
                if s.page.as_deref() == Some(name) {
                    s.page = None;
                }
            }
        }
        if self.page == name {
            self.set_page(first);
        }
    }
}

// ── Тема, сон, устройство ────────────────────────────────────────────────────

impl App {
    fn theme_section(&mut self, ui: &mut Ui) {
        theme::page_header(ui, icon::PALETTE, "Тема", "Цвета и шрифт плиток. Превью ниже — текущая страница.");
        let system = self.system_theme.clone();
        inspector::card(ui, "Оформление", |ui| {
            if let Some(sys) = &system {
                let mut inherit = self.cfg.theme.is_none();
                ui.horizontal(|ui| {
                    if ui.radio_value(&mut inherit, true, "как в системе (тема bash-theme)").changed() || ui.radio_value(&mut inherit, false, "своя").changed() {
                        self.cfg.theme = if inherit { None } else { Some(sys.clone()) };
                    }
                });
                if inherit {
                    ui.horizontal(|ui| {
                        swatch(ui, sys.background, "фон");
                        swatch(ui, sys.foreground, "текст");
                        swatch(ui, sys.accent, "полосы");
                    });
                    theme::hint(ui, "Меняется вместе с `bash-theme set` — после пересборки NixOS.");
                }
            } else if self.cfg.theme.is_none() {
                self.cfg.theme = Some(Theme::default());
            }
            let fonts = self.fonts.clone();
            if let Some(t) = &mut self.cfg.theme {
                ui.add_space(4.0);
                inspector::grid(ui, Id::unique("theme"), |ui| {
                    inspector::label(ui, "Фон");
                    color(ui, &mut t.background);
                    ui.end_row();
                    inspector::label(ui, "Текст");
                    color(ui, &mut t.foreground);
                    ui.end_row();
                    inspector::label(ui, "Полосы виджетов");
                    color(ui, &mut t.accent);
                    ui.end_row();
                    inspector::label(ui, "Шрифт");
                    let current = t.font.clone().unwrap_or_else(|| "системный".into());
                    egui::ComboBox::from_id_salt("font").selected_text(current).width(260.0).height(360.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut t.font, None, "системный");
                        for f in &fonts {
                            ui.selectable_value(&mut t.font, Some(f.clone()), f);
                        }
                    });
                    ui.end_row();
                });
                if fonts.is_empty() {
                    theme::hint(ui, "Список шрифтов загружается…");
                }
            }
        });
        self.panel_view(ui, false);
    }

    fn sleep_section(&mut self, ui: &mut Ui) {
        theme::page_header(ui, icon::SLEEP, "Сон", "Своя страница, пока панелью и ПК не пользуются, и перед сном ПК.");
        let pages = self.page_names();
        let first = self.cfg.page.keys().next().cloned().unwrap_or_default();
        inspector::card(ui, "Режим сна", |ui| {
            let mut on = self.cfg.sleep.is_some();
            if ui.checkbox(&mut on, "включён").changed() {
                self.cfg.sleep = on.then(|| SleepConfig {
                    page: pages.iter().find(|p| p.as_str() == "sleep").cloned().unwrap_or(first.clone()),
                    after: Some(300.0),
                    brightness: None,
                    respect_inhibitors: false,
                });
            }
            let Some(sleep) = &mut self.cfg.sleep else { return };
            inspector::grid(ui, Id::unique("sleep"), |ui| {
                inspector::label(ui, "Страница");
                egui::ComboBox::from_id_salt("sleep-page").selected_text(sleep.page.clone()).width(200.0).show_ui(ui, |ui| {
                    for p in &pages {
                        ui.selectable_value(&mut sleep.page, p.clone(), p);
                    }
                });
                ui.end_row();
                inspector::label(ui, "Засыпать");
                ui.horizontal(|ui| {
                    let mut idle = sleep.after.is_some();
                    if ui.checkbox(&mut idle, "через").changed() {
                        sleep.after = idle.then_some(300.0);
                    }
                    if let Some(after) = &mut sleep.after {
                        let mut minutes = *after / 60.0;
                        if ui.add(egui::DragValue::new(&mut minutes).range(0.1..=600.0).speed(0.1).suffix(" мин")).changed() {
                            *after = (minutes * 60.0).round();
                        }
                        ui.label(RichText::new("без нажатий и движения мыши").color(theme::TEXT_DIM));
                    } else {
                        ui.label(RichText::new("только по команде и со сном ПК").color(theme::TEXT_FAINT));
                    }
                });
                ui.end_row();
                inspector::label(ui, "Яркость во сне");
                ui.horizontal(|ui| {
                    let mut own = sleep.brightness.is_some();
                    if ui.checkbox(&mut own, "своя").changed() {
                        sleep.brightness = own.then_some(30);
                    }
                    if let Some(b) = &mut sleep.brightness {
                        ui.add(egui::Slider::new(b, 0..=100).suffix("%"));
                    }
                });
                ui.end_row();
                inspector::label(ui, "Запреты");
                ui.checkbox(&mut sleep.respect_inhibitors, "не засыпать, пока приложения запрещают бездействие (видео, звонок)");
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let running = self.status.running;
                if ui.add_enabled(running, egui::Button::new(format!("{} Усыпить сейчас", icon::SLEEP))).clicked() {
                    daemon_command("sleep");
                }
                if ui.add_enabled(running, egui::Button::new("Разбудить")).clicked() {
                    daemon_command("wake");
                }
                if !running {
                    theme::hint(ui, "демон не запущен");
                }
            });
            theme::hint(ui, "Будит любое нажатие (команда кнопки при этом не срабатывает), возвращение к ПК и выход ПК из сна. Сохрани, чтобы демон узнал о новых настройках.");
        });
        if let Some(sleep) = &self.cfg.sleep
            && self.cfg.page.contains_key(&sleep.page)
        {
            let (keep, sleep_page) = (self.page.clone(), sleep.page.clone());
            self.page = sleep_page;
            self.panel_view(ui, false);
            self.page = keep;
        }
    }

    fn device_section(&mut self, ui: &mut Ui) {
        theme::page_header(ui, icon::DEVICE, "Устройство", "Демон, панель и общие настройки.");
        let status = self.status.clone();
        inspector::card(ui, "Сейчас", |ui| {
            ui.horizontal(|ui| {
                if status.running {
                    theme::status_pill(ui, theme::OK, "демон работает");
                    if !status.known {
                        theme::status_pill(ui, theme::WARN, "старая версия — подробностей не сообщает");
                    } else if status.panel {
                        theme::status_pill(ui, theme::OK, "панель подключена");
                        theme::status_pill(ui, theme::TEXT_DIM, &format!("страница: {}", status.page));
                        if status.sleeping {
                            theme::status_pill(ui, theme::TEXT_DIM, "спит");
                        }
                    } else {
                        theme::status_pill(ui, theme::WARN, "панель не подключена");
                    }
                } else {
                    theme::status_pill(ui, theme::TEXT_FAINT, "демон не запущен");
                }
            });
            if !status.running {
                theme::hint(ui, "Запуск: systemctl --user start voidpanel (с NixOS-модулем) или просто `voidpanel` в терминале.");
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(status.running, egui::Button::new(format!("{} Перечитать конфиг", icon::REFRESH))).clicked() {
                    daemon_command("reload");
                }
                ui.checkbox(&mut self.mirror, "показывать на панели страницу, открытую в редакторе");
            });
        });

        let pages = self.page_names();
        inspector::card(ui, "Общее", |ui| {
            inspector::grid(ui, Id::unique("general"), |ui| {
                inspector::label(ui, "Яркость");
                ui.add(egui::Slider::new(&mut self.cfg.brightness, 0..=100).suffix("%"));
                ui.end_row();
                inspector::label(ui, "Стартовая страница");
                egui::ComboBox::from_id_salt("start").selected_text(self.cfg.start_page.clone()).width(200.0).show_ui(ui, |ui| {
                    for p in &pages {
                        ui.selectable_value(&mut self.cfg.start_page, p.clone(), p);
                    }
                });
                ui.end_row();
                inspector::label(ui, "Язык дат");
                inspector::text(ui, &mut self.cfg.locale, "как в системе (например, ru_RU)");
                ui.end_row();
            });
        });

        inspector::card(ui, "Файлы", |ui| {
            let home = std::env::var("HOME").unwrap_or_default();
            let short = |p: &Path| p.display().to_string().replace(&home, "~");
            inspector::grid(ui, Id::unique("files"), |ui| {
                inspector::label(ui, "Свой конфиг");
                let user = self.source.user_path();
                ui.label(format!("{}{}", short(user), if user.exists() { "" } else { "  (ещё нет)" }));
                ui.end_row();
                if let Some(sys) = self.source.system_path() {
                    inspector::label(ui, "Системный");
                    ui.label(short(sys));
                    ui.end_row();
                }
            });
            theme::hint(ui, "Пока своего файла нет, панель работает по системному. Тема берётся из системного, если в своём её нет.");
        });
    }
}

// ── Вспомогательное ──────────────────────────────────────────────────────────

/// Конфиг для редактора: свой файл, иначе копия системного (без темы — пусть наследуется),
/// иначе пустая страница. Возвращает ещё «как на диске» и предупреждение, если файл не читается.
fn load(source: &ConfigSource) -> (Config, String, Option<String>) {
    let user = source.user_path();
    let (mut cfg, note) = if user.exists() {
        match Config::read(user) {
            Ok(c) => (c, None),
            Err(e) => (empty_config(), Some(format!("Свой конфиг не читается, начинаю с чистого: {e:#}"))),
        }
    } else if let Some(sys) = source.system_path() {
        match Config::read(sys) {
            Ok(mut c) => {
                c.theme = None;
                (c, None)
            }
            Err(_) => (empty_config(), None),
        }
    } else {
        (empty_config(), None)
    };
    if cfg.page.is_empty() {
        cfg.page.insert(cfg.start_page.clone(), PageConfig::default());
    }
    let toml = cfg.to_toml().unwrap_or_default();
    // Своего файла нет — «на диске» то же, что в редакторе: несохранённого пока нет.
    (cfg, toml, note)
}

fn empty_config() -> Config {
    toml::from_str("").expect("пустой конфиг всегда разбирается")
}

fn pick_page(cfg: &Config) -> String {
    if cfg.page.contains_key(&cfg.start_page) { cfg.start_page.clone() } else { cfg.page.keys().next().cloned().unwrap_or_else(|| "main".into()) }
}

fn write_atomically(path: &Path, text: &str) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Через временный файл: демон не прочтёт наполовину записанный конфиг.
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn spawn_status(ctx: &egui::Context) -> Receiver<Status> {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    thread::spawn(move || {
        loop {
            let status = match control::send("status") {
                Ok(s) => parse_status(&s),
                // Демон старее редактора и не знает `status` — но жив.
                Err(_) if control::send("ping").is_ok() => Status { running: true, known: false, ..Default::default() },
                Err(_) => Status::default(),
            };
            if tx.send(status).is_err() {
                return;
            }
            ctx.request_repaint();
            thread::sleep(Duration::from_secs(2));
        }
    });
    rx
}

fn parse_status(s: &str) -> Status {
    let field = |key: &str| s.split(' ').find_map(|kv| kv.strip_prefix(key)).unwrap_or("");
    Status {
        running: true,
        known: true,
        panel: field("panel=") == "yes",
        sleeping: field("sleeping=") == "yes",
        page: s.split_once("page=").map(|(_, p)| p.to_string()).unwrap_or_default(),
    }
}

fn daemon_command(cmd: &str) {
    let cmd = cmd.to_string();
    thread::spawn(move || {
        if let Err(e) = control::send(&cmd) {
            eprintln!("{cmd}: {e:#}");
        }
    });
}

fn span_map(page: Option<&PageConfig>) -> std::collections::HashMap<Target, usize> {
    let mut map = std::collections::HashMap::new();
    if let Some(page) = page {
        for (i, span) in page.span.iter().enumerate() {
            for t in span.targets() {
                map.insert(t, i);
            }
        }
    }
    map
}

fn tile_key(target: Target) -> (bool, String) {
    match target {
        Target::Key(k) => (false, k.to_string()),
        Target::Side(t) => (true, t.to_string()),
    }
}

fn tile_get(page: &PageConfig, target: Target) -> Option<&TileConfig> {
    let (side, k) = tile_key(target);
    if side { page.side.get(&k) } else { page.key.get(&k) }
}

fn tile_entry(page: &mut PageConfig, target: Target) -> &mut TileConfig {
    let (side, k) = tile_key(target);
    if side { page.side.entry(k).or_default() } else { page.key.entry(k).or_default() }
}

fn tile_remove(page: &mut PageConfig, target: Target) {
    let (side, k) = tile_key(target);
    if side {
        page.side.remove(&k);
    } else {
        page.key.remove(&k);
    }
}

fn is_empty(t: &TileConfig) -> bool {
    t.image.is_none()
        && t.icon.is_none()
        && t.text.is_none()
        && t.size.is_none()
        && t.background.is_none()
        && t.foreground.is_none()
        && t.command.is_none()
        && t.page.is_none()
        && t.widget.is_none()
}

fn page_name_error(name: &str, existing: &[String], renaming: Option<&str>) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return Some("введи имя".into());
    }
    if name.chars().any(|c| !(c.is_alphanumeric() || c == '-' || c == '_')) {
        return Some("только буквы, цифры, «-» и «_»".into());
    }
    if renaming != Some(name) && existing.iter().any(|e| e == name) {
        return Some("такая страница уже есть".into());
    }
    None
}

fn name_input(ui: &mut Ui, name: &mut String, err: Option<&str>) {
    let r = ui.add(egui::TextEdit::singleline(name).hint_text("например: media").desired_width(f32::INFINITY));
    r.request_focus();
    match err {
        Some(e) if !name.is_empty() => {
            ui.label(RichText::new(e).size(12.0).color(theme::ERR));
        }
        _ => {
            ui.label(RichText::new(" ").size(12.0));
        }
    }
}

fn color(ui: &mut Ui, c: &mut Color) {
    let mut rgb = c.0.0;
    if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
        *c = Color(Rgb(rgb));
    }
}

fn swatch(ui: &mut Ui, c: Color, label: &str) {
    let [r, g, b] = c.0.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::hover());
    ui.painter().rect(rect, 5, Color32::from_rgb(r, g, b), egui::Stroke::new(1.0, theme::BORDER_STRONG), egui::StrokeKind::Inside);
    ui.label(RichText::new(label).color(theme::TEXT_DIM));
    ui.add_space(8.0);
}

fn shorten(s: &str, max: usize) -> String {
    let line = s.lines().next().unwrap_or("");
    if line.chars().count() <= max { line.to_string() } else { format!("{}…", line.chars().take(max).collect::<String>()) }
}

fn section_from_env() -> Section {
    match std::env::var("VOIDPANEL_SECTION").as_deref() {
        Ok("theme") => Section::Theme,
        Ok("sleep") => Section::Sleep,
        Ok("device") => Section::Device,
        _ => Section::Keys,
    }
}

/// Для снимков при разработке: `VOIDPANEL_SELECT=key:7` или `side:1` или `span:0`.
fn selection_from_env() -> Option<Selection> {
    let v = std::env::var("VOIDPANEL_SELECT").ok()?;
    let (kind, n) = v.split_once(':')?;
    let n: u8 = n.parse().ok()?;
    match kind {
        "key" if n < KEY_COUNT => Some(Selection::Tile(Target::Key(n))),
        "side" if n < SIDE_TILES => Some(Selection::Tile(Target::Side(n))),
        "span" => Some(Selection::Span(usize::from(n))),
        _ => None,
    }
}

/// Значок окна: панель 5×3 со столбцом экранчика, рисуется кодом — без файлов.
fn window_icon() -> egui::IconData {
    const S: u32 = 64;
    let mut rgba = vec![0u8; (S * S * 4) as usize];
    let mut fill = |x0: u32, y0: u32, w: u32, h: u32, r: f32, c: [u8; 4]| {
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                // Скругление углов: точки за дугой не красим.
                let dx = (x as f32 + 0.5 - (x0 as f32 + r)).min(0.0).abs().max((x as f32 + 0.5 - (x0 + w) as f32 + r).max(0.0));
                let dy = (y as f32 + 0.5 - (y0 as f32 + r)).min(0.0).abs().max((y as f32 + 0.5 - (y0 + h) as f32 + r).max(0.0));
                if dx * dx + dy * dy > r * r {
                    continue;
                }
                let i = ((y * S + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&c);
            }
        }
    };
    fill(2, 10, 60, 44, 8.0, [0x16, 0x18, 0x1D, 255]);
    for row in 0..3 {
        for col in 0..5 {
            fill(7 + col * 9, 16 + row * 11, 7, 8, 1.5, [0xF4, 0xF5, 0xF7, 255]);
        }
    }
    fill(52, 15, 6, 34, 2.0, [0x8E, 0x94, 0x9E, 255]);
    egui::IconData { rgba, width: S, height: S }
}
