//! Редактор VoidPanel (`voidpanel gui`): страницы, плитки, тема и сон — с живым превью.
//!
//! Сохраняет в свой конфиг (`~/.config/voidpanel/config.toml`). Демон замечает файл
//! сам, а редактор ещё и просит его перечитать — панель обновляется сразу.
//! Если своего конфига нет, редактор начинает с системного (NixOS), а тема
//! по-прежнему берётся оттуда, пока не выбрана своя.
//!
//! Устройство: `board` — вкладки страниц и макет панели, `inspector` — настройки
//! выбранного, `sections` — тема, сон и устройство, `edit` — сами правки конфига
//! и история отмены, `preview` — отрисовка в отдельном потоке, `files` — выбор файлов,
//! `scripts` — раздел скриптов на Rhai.

mod board;
mod edit;
mod files;
mod inspector;
mod preview;
mod scripts;
mod sections;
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

use eframe::egui::{self, Color32, Id, Key, Modifiers, RichText, Ui};

use self::{edit::History, files::FileBrowser, inspector::PickFor, preview::Preview, theme::icon};
use crate::{
    config::{Config, ConfigSource, PageConfig, Place, Theme, TileConfig, WidgetKind},
    control,
    panel::{COLS, KEY_COUNT, SIDE_TILES, Target},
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
    Scripts,
    Device,
}

/// Что выбрано на макете панели.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Selection {
    /// Одна или несколько обычных плиток — в порядке выбора (он же порядок частей,
    /// если объединить их в растяжку). Никогда не пустой.
    Tiles(Vec<Target>),
    Span(usize),
}

impl Selection {
    fn single(&self) -> Option<Target> {
        match self {
            Selection::Tiles(v) if v.len() == 1 => Some(v[0]),
            _ => None,
        }
    }
}

enum Dialog {
    NewPage(String),
    Rename { old: String, new: String },
    Delete(String),
    NewScript(String),
    Quit,
}

/// Выбор файла: для чего (картинка какой плитки или скрипт) и чем закончился.
struct Pick {
    page: String,
    selection: Option<Selection>,
    what: PickFor,
    /// Картинка, что уже стоит: окно откроется рядом с ней.
    current: Option<PathBuf>,
    /// Ждём ответа системного окна (портала). `None` — открыт встроенный выбор.
    waiting: Option<Receiver<Result<Option<PathBuf>, String>>>,
    /// Само системное окно — закрыть, если перешли на встроенный выбор.
    request: files::PortalRequest,
}

/// Страница-образец для вкладки «Тема»: показать цвета на тексте, значке и полосе.
/// С пробелом в начале — такое имя в редакторе не набрать, с настоящей не совпадёт.
const SAMPLE_PAGE: &str = " образец";

/// Что сейчас с демоном (опрос `voidpanel status` раз в пару секунд).
#[derive(Clone, Default)]
struct Status {
    running: bool,
    /// Демон сообщает подробности (новая версия) — иначе знаем только, что жив.
    known: bool,
    panel: bool,
    sleeping: bool,
    page: String,
    /// Сколько скриптов работает; `None` — демон об этом не сообщает (старая версия).
    scripts: Option<usize>,
    script_errors: Vec<String>,
}

struct App {
    source: ConfigSource,
    /// Редактируемый конфиг. `theme: None` — тема из системного конфига.
    cfg: Config,
    /// Что лежит на диске (TOML) — для «есть несохранённое».
    saved: String,
    history: History,
    system_theme: Option<Theme>,
    section: Section,
    page: String,
    selection: Option<Selection>,
    /// Скопированная плитка (она же — TOML в системном буфере обмена).
    clipboard: Option<TileConfig>,
    dialog: Option<Dialog>,
    preview: Preview,
    status: Status,
    status_rx: Receiver<Status>,
    pick: Option<Pick>,
    /// Встроенный выбор файла (когда системного окна нет).
    browser: Option<FileBrowser>,
    /// Системное окно уже не открылось — дальше сразу встроенный выбор.
    portal_failed: bool,
    last_dir: Option<PathBuf>,
    fonts: Vec<String>,
    #[allow(clippy::type_complexity)]
    fonts_rx: Option<Receiver<(Vec<String>, Vec<(String, Vec<u8>, u32)>)>>,
    sensors: Vec<String>,
    toast: Option<(String, Color32, Instant)>,
    /// Показывать на панели страницу, открытую в редакторе.
    mirror: bool,
    /// Окно закрывается без вопроса: выбрали «выйти без сохранения» или уже сохранили.
    quitting: bool,
    screenshot: Option<(PathBuf, Instant, bool)>,
    /// Скрипт, открытый в разделе «Скрипты».
    script_edit: Option<scripts::ScriptEdit>,
    /// Исходник картинки выбранной плитки — для площадки, где её двигают мышью.
    pad_source: Option<(PathBuf, Option<(egui::TextureHandle, egui::Vec2)>)>,
}

impl App {
    fn new(cc: &eframe::CreationContext, source: ConfigSource) -> Self {
        theme::install(&cc.egui_ctx);
        let (cfg, saved, note) = load(&source);
        let system_theme = source.system_path().and_then(|p| Config::read(p).ok()).and_then(|c| c.theme);
        let page = std::env::var("VOIDPANEL_PAGE").ok().filter(|p| cfg.page.contains_key(p)).unwrap_or_else(|| pick_page(&cfg));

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
            preview: Preview::new(&cc.egui_ctx, base_dir(&source)),
            status_rx: spawn_status(&cc.egui_ctx),
            history: History::new(&cfg),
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
            browser: None,
            portal_failed: false,
            last_dir: None,
            fonts: Vec::new(),
            fonts_rx: Some(fonts_rx),
            sensors: crate::widgets::temperature_sensors(),
            toast: None,
            mirror: false,
            quitting: false,
            script_edit: None,
            pad_source: None,
            screenshot: std::env::var_os("VOIDPANEL_SCREENSHOT").map(|p| (PathBuf::from(p), Instant::now(), false)),
        };
        if let Some(note) = note {
            app.toast(note, theme::WARN);
        }
        // Для проверки при разработке: сразу открыть выбор картинки —
        // `VOIDPANEL_PICK=portal` (системное окно) или `builtin` (встроенное).
        match std::env::var("VOIDPANEL_PICK").as_deref() {
            Ok("builtin") => {
                app.portal_failed = true;
                app.start_pick(PickFor::Tile);
            }
            Ok("portal") => app.start_pick(PickFor::Tile),
            _ => {}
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

    /// Есть несохранённое: в конфиге или в открытом скрипте.
    fn dirty(&self) -> bool {
        self.config_dirty() || self.script_dirty()
    }

    fn config_dirty(&self) -> bool {
        self.current_toml() != self.saved
    }

    fn page_names(&self) -> Vec<String> {
        self.cfg.page.keys().cloned().collect()
    }

    fn page_cfg(&mut self) -> Option<&mut PageConfig> {
        self.cfg.page.get_mut(&self.page)
    }

    /// Сохранить конфиг и открытый скрипт. `true` — всё записано.
    fn save(&mut self) -> bool {
        let script = !self.script_dirty() || self.save_script();
        if !self.config_dirty() {
            if script && self.status.running {
                // Демон и сам заметит правку скрипта, но так — сразу.
                daemon_command("reload");
                self.toast("Скрипт сохранён — демон перечитал его", theme::OK);
            }
            return script;
        }
        script && self.save_config()
    }

    fn save_config(&mut self) -> bool {
        if let Err(e) = self.effective().validated(&base_dir(&self.source)) {
            self.toast(format!("Не сохранено: {e:#}"), theme::ERR);
            return false;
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
                true
            }
            Err(e) => {
                self.toast(format!("Не удалось записать: {e:#}"), theme::ERR);
                false
            }
        }
    }

    /// Вернуть то, что на диске. Это обычная правка — её можно отменить через Ctrl+Z.
    fn revert(&mut self) {
        let (cfg, saved, _) = load(&self.source);
        self.history.split();
        self.cfg = cfg;
        self.saved = saved;
        if !self.cfg.page.contains_key(&self.page) {
            self.page = pick_page(&self.cfg);
        }
        self.selection = None;
        self.revert_script();
        self.toast("Вернул сохранённое (Ctrl+Z — передумать)", theme::TEXT_DIM);
    }

    fn undo(&mut self) {
        if self.history.undo(&mut self.cfg) {
            self.after_history();
        }
    }

    fn redo(&mut self) {
        if self.history.redo(&mut self.cfg) {
            self.after_history();
        }
    }

    fn after_history(&mut self) {
        if !self.cfg.page.contains_key(&self.page) {
            self.page = pick_page(&self.cfg);
        }
        self.fix_selection();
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

    /// Выбор не должен указывать на то, чего больше нет (после отмены, удаления…).
    fn fix_selection(&mut self) {
        let Some(page) = self.cfg.page.get(&self.page) else {
            self.selection = None;
            return;
        };
        self.selection = match self.selection.take() {
            Some(Selection::Span(i)) if i < page.span.len() => Some(Selection::Span(i)),
            Some(Selection::Tiles(v)) => {
                let v: Vec<Target> = v.into_iter().filter(|&t| edit::span_at(page, t).is_none()).collect();
                (!v.is_empty()).then_some(Selection::Tiles(v))
            }
            _ => None,
        };
    }

    /// Показать место в конфиге: страница, выбор и раздел «Кнопки».
    fn reveal(&mut self, place: &Place) {
        let (page, selection) = match place {
            Place::Tile { page, target } => (page, Selection::Tiles(vec![*target])),
            Place::Span { page, index } => (page, Selection::Span(*index)),
        };
        self.section = Section::Keys;
        self.set_page(page.clone());
        self.selection = Some(selection);
    }

    // ── Действия над выбранным: из инспектора, меню и с клавиатуры ──────────

    fn copy_selection(&mut self, ctx: &egui::Context) {
        let Some(target) = self.selection.as_ref().and_then(Selection::single) else { return };
        let Some(tile) = self.cfg.page.get(&self.page).and_then(|p| edit::tile_get(p, target)).cloned() else { return };
        // В системный буфер — TOML: плитку можно вставить и в конфиг, и в другой редактор.
        if let Ok(text) = toml::to_string(&tile) {
            ctx.copy_text(text);
        }
        self.clipboard = Some(tile);
        self.toast("Плитка скопирована", theme::TEXT_DIM);
    }

    /// Вставить: из системного буфера, если там плитка (TOML), иначе — скопированное здесь.
    fn paste_into_selection(&mut self, text: Option<&str>) {
        let Some(Selection::Tiles(targets)) = self.selection.clone() else { return };
        let from_text = text.and_then(|t| toml::from_str::<TileConfig>(t).ok()).filter(|t| !t.is_empty());
        let Some(tile) = from_text.or_else(|| self.clipboard.clone()) else { return };
        self.history.split();
        let page = self.page.clone();
        let Some(page_cfg) = self.cfg.page.get_mut(&page) else { return };
        let mut err = None;
        for t in targets {
            if let Err(e) = edit::paste_tile(page_cfg, t, tile.clone()) {
                err = Some(e);
            }
        }
        if let Some(e) = err {
            self.toast(e, theme::WARN);
        }
    }

    /// Очистить выбранные плитки или удалить выбранную растяжку.
    fn clear_selection(&mut self) {
        let Some(selection) = self.selection.clone() else { return };
        self.history.split();
        let Some(page) = self.page_cfg() else { return };
        match selection {
            Selection::Tiles(v) => {
                for t in v {
                    edit::tile_remove(page, t);
                }
            }
            Selection::Span(i) => {
                if i < page.span.len() {
                    page.span.remove(i);
                }
                self.selection = None;
            }
        }
    }

    /// Выбранные плитки — в одну растяжку (порядок мест — порядок выбора).
    fn merge_selection(&mut self) {
        let Some(Selection::Tiles(v)) = self.selection.clone() else { return };
        self.history.split();
        let Some(page) = self.page_cfg() else { return };
        match edit::merge_into_span(page, &v) {
            Ok(i) => self.selection = Some(Selection::Span(i)),
            Err(e) => self.toast(e, theme::WARN),
        }
    }

    fn split_selection(&mut self) {
        let Some(Selection::Span(i)) = self.selection.clone() else { return };
        self.history.split();
        let Some(page) = self.page_cfg() else { return };
        let targets = edit::split_span(page, i);
        self.selection = (!targets.is_empty()).then_some(Selection::Tiles(targets));
    }

    fn move_tile(&mut self, from: Target, to: Target) {
        self.history.split();
        let Some(page) = self.page_cfg() else { return };
        match edit::move_tile(page, from, to) {
            Ok(()) => self.selection = Some(Selection::Tiles(vec![to])),
            Err(e) => self.toast(e, theme::WARN),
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
        if let Some(rx) = self.pick.as_ref().and_then(|p| p.waiting.as_ref())
            && let Ok(result) = rx.try_recv()
        {
            match result {
                Ok(Some(path)) => self.finish_pick(path),
                Ok(None) => self.pick = None,
                Err(e) => {
                    eprintln!("системное окно выбора файла: {e}");
                    self.portal_failed = true;
                    self.toast("Системное окно выбора не открылось — вот встроенное", theme::WARN);
                    self.open_browser();
                }
            }
        }
        self.preview.poll(ctx);
    }

    /// Файл выбран — ставим его туда, для чего выбирали.
    fn finish_pick(&mut self, path: PathBuf) {
        let Some(pick) = self.pick.take() else { return };
        self.last_dir = path.parent().map(Path::to_path_buf);
        if pick.what == PickFor::Script {
            self.attach_script(path);
            return;
        }
        self.history.split();
        if let Some(selection) = &pick.selection {
            self.apply_picked(&pick.page, selection, pick.what, path);
        }
    }

    /// Встроенный выбор вместо системного (или если системного нет).
    fn open_browser(&mut self) {
        let Some(pick) = &mut self.pick else { return };
        if pick.waiting.take().is_some() {
            pick.request.close();
        }
        let kind = if pick.what == PickFor::Script { files::Kind::Script } else { files::Kind::Image };
        self.browser = Some(FileBrowser::new(kind, pick.current.as_deref(), self.last_dir.as_deref()));
    }

    fn apply_picked(&mut self, page: &str, selection: &Selection, what: PickFor, path: PathBuf) {
        let Selection::Tiles(targets) = selection else { return };
        let Some(page) = self.cfg.page.get_mut(page) else { return };
        for &target in targets {
            if edit::span_at(page, target).is_some() {
                continue;
            }
            let mut tile = edit::tile_get(page, target).cloned().unwrap_or_default();
            match what {
                PickFor::Tile => tile.image = Some(path.clone()),
                PickFor::Rule(i) => {
                    if let Some(rule) = tile.when.get_mut(i) {
                        rule.image = Some(path.clone());
                    }
                }
                PickFor::Script => {}
            }
            edit::tile_set(page, target, tile);
        }
    }

    /// «Обзор»: системное окно через портал, а если его нет — встроенное.
    fn start_pick(&mut self, what: PickFor) {
        let selection = self.selection.clone();
        if (what != PickFor::Script && selection.is_none()) || self.pick.is_some() || self.browser.is_some() {
            return;
        }
        let current = match (&selection, what) {
            (_, PickFor::Script) => None,
            (Some(Selection::Tiles(v)), _) => self.cfg.page.get(&self.page).and_then(|p| edit::tile_get(p, v[0])).and_then(|t| match what {
                PickFor::Tile => t.image.clone(),
                PickFor::Rule(i) => t.when.get(i).and_then(|r| r.image.clone()),
                PickFor::Script => None,
            }),
            _ => None,
        }
        .map(|p| crate::config::resolve(&base_dir(&self.source), &p));
        let kind = if what == PickFor::Script { files::Kind::Script } else { files::Kind::Image };
        let request = files::PortalRequest::default();
        self.pick = Some(Pick { page: self.page.clone(), selection, what, current: current.clone(), waiting: None, request: request.clone() });
        if self.portal_failed {
            self.open_browser();
            return;
        }
        let start = current.as_deref().and_then(Path::parent).map(Path::to_path_buf).or_else(|| self.last_dir.clone());
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            tx.send(files::portal_pick(kind, start.as_deref(), &request)).ok();
        });
        if let Some(pick) = &mut self.pick {
            pick.waiting = Some(rx);
        }
    }

    /// Что видит превью: конфиг демона, а на вкладке «Тема» — ещё и образец.
    fn preview_config(&self) -> Config {
        let mut cfg = self.effective();
        if self.section == Section::Theme {
            let mut sample = PageConfig::default();
            sample.key.insert("0".into(), TileConfig { text: Some("Текст".into()), ..Default::default() });
            sample.key.insert("1".into(), TileConfig { icon: Some("★".into()), text: Some("Подпись".into()), ..Default::default() });
            sample.key.insert(
                "2".into(),
                TileConfig {
                    widget: Some(WidgetKind::Command),
                    run: Some("echo 65".into()),
                    text: Some("{value}%".into()),
                    bar: true,
                    interval: Some(3600.0),
                    ..Default::default()
                },
            );
            cfg.page.insert(SAMPLE_PAGE.into(), sample);
        }
        cfg
    }

    // ── Клавиатура ───────────────────────────────────────────────────────────

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S)) {
            self.save();
        }
        // Остальное — только когда не печатают в поле и не открыт диалог или меню
        // (например, выбор цвета): там у Ctrl+Z, Ctrl+V, Del и стрелок своё значение.
        if self.dialog.is_some() || self.browser.is_some() || egui::Popup::is_any_open(ctx) || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let redo = ctx.input_mut(|i| {
            i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y)
        });
        if redo {
            self.redo();
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z)) {
            self.undo();
        }
        if self.section != Section::Keys {
            return;
        }
        let (copy, paste) = ctx.input(|i| {
            let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
            let paste = i.events.iter().find_map(|e| match e {
                egui::Event::Paste(t) => Some(t.clone()),
                _ => None,
            });
            (copy, paste)
        });
        if copy {
            self.copy_selection(ctx);
        }
        if let Some(text) = paste {
            self.paste_into_selection(Some(&text));
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::V)) {
            // Системный буфер пуст — вставляем скопированное здесь.
            self.paste_into_selection(None);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace)) {
            self.clear_selection();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.selection = None;
        }
        // Стрелки двигают выбор по кнопкам, справа от крайнего столбца — экранчик.
        let arrows = [(Key::ArrowLeft, -1i32, 0i32), (Key::ArrowRight, 1, 0), (Key::ArrowUp, 0, -1), (Key::ArrowDown, 0, 1)];
        for (key, dx, dy) in arrows {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key)) {
                let from = match &self.selection {
                    Some(Selection::Tiles(v)) => v.last().copied(),
                    _ => None,
                };
                let to = from.map_or(Some(Target::Key(0)), |t| step(t, dx, dy));
                if let Some(to) = to {
                    let span = self.cfg.page.get(&self.page).and_then(|p| edit::span_at(p, to));
                    self.selection = Some(span.map_or(Selection::Tiles(vec![to]), Selection::Span));
                }
            }
        }
    }
}

/// Соседнее место на панели: сетка 5×3 и столбец экранчика справа.
fn step(t: Target, dx: i32, dy: i32) -> Option<Target> {
    let cols = i32::from(COLS);
    let (x, y) = match t {
        Target::Key(k) => (i32::from(k) % cols, i32::from(k) / cols),
        Target::Side(s) => (cols, i32::from(s)),
    };
    let (x, y) = (x + dx, y + dy);
    match (x, y) {
        (_, y) if !(0..3).contains(&y) => None,
        (x, y) if x == cols => Some(Target::Side(y as u8)),
        (x, y) if (0..cols).contains(&x) => Some(Target::Key((y * cols + x) as u8)),
        _ => None,
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.shortcuts(&ctx);
        self.fix_selection();
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.dirty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::Quit);
        }

        let bar = |margin: egui::Margin| egui::Frame::NONE.fill(theme::BG_SIDE).inner_margin(margin);
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(200.0)
            .frame(bar(egui::Margin::symmetric(12, 14)))
            .show(ui, |ui| self.sidebar(ui));
        egui::Panel::bottom("status")
            .resizable(false)
            .exact_size(44.0)
            .frame(bar(egui::Margin::symmetric(14, 0)))
            .show(ui, |ui| self.bottom_bar(ui));
        if self.section == Section::Keys {
            // На узком окне (тайлинг, полэкрана) инспектор уступает место панели.
            let width = (ui.available_width() * 0.42).clamp(360.0, 450.0);
            egui::Panel::right("inspector")
                .resizable(false)
                .exact_size(width)
                .frame(egui::Frame::NONE.fill(theme::BG).inner_margin(egui::Margin { left: 16, right: 18, top: 14, bottom: 8 }))
                .show(ui, |ui| self.inspector(ui));
        }
        let central = egui::Frame::NONE.fill(theme::BG).inner_margin(egui::Margin { left: 22, right: 18, top: 14, bottom: 12 });
        egui::CentralPanel::default().frame(central).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.section {
                Section::Keys => self.keys_section(ui),
                Section::Theme => self.theme_section(ui),
                Section::Sleep => self.sleep_section(ui),
                Section::Scripts => self.scripts_section(ui),
                Section::Device => self.device_section(ui),
            });
        });

        self.dialogs(&ctx);

        // Всё, что поменялось за кадр: в историю и в превью.
        let toml = self.current_toml();
        self.history.track(&self.cfg, &toml);
        let shown = self.preview_config();
        self.preview.update(&shown, &shown.to_toml().unwrap_or_default());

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
            ui.label(RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).size(11.5).color(theme::TEXT_FAINT));
        });
        ui.label(RichText::new("   Mad Dog GK150K").size(12.0).color(theme::TEXT_FAINT));
        ui.add_space(14.0);
        for (section, ic, name) in [
            (Section::Keys, icon::KEYS, "Кнопки"),
            (Section::Theme, icon::PALETTE, "Тема"),
            (Section::Sleep, icon::SLEEP, "Сон"),
            (Section::Scripts, icon::CODE, "Скрипты"),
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
            // Подробности и что делать — в разделе «Устройство».
            let pill = theme::status_pill(ui, color, &text).interact(egui::Sense::click());
            if pill.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Подробнее — «Устройство»").clicked() {
                self.section = Section::Device;
            }
        });
    }

    fn bottom_bar(&mut self, ui: &mut Ui) {
        let dirty = self.dirty();
        ui.horizontal_centered(|ui| {
            if theme::icon_button(ui, self.history.can_undo(), icon::UNDO, "Отменить (Ctrl+Z)").clicked() {
                self.undo();
            }
            if theme::icon_button(ui, self.history.can_redo(), icon::REDO, "Повторить (Ctrl+Shift+Z)").clicked() {
                self.redo();
            }
            // Ошибку на самой плитке видно в «Кнопках»; из других разделов — ссылка туда.
            if self.section != Section::Keys
                && let Some(problem) = self.preview.error.clone()
            {
                ui.add_space(8.0);
                let label = ui.add(
                    egui::Label::new(RichText::new(format!("{}  ошибка в конфиге", icon::ALERT)).size(12.5).color(theme::ERR))
                        .sense(egui::Sense::click()),
                );
                if label.on_hover_text(&problem.text).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    match &problem.place {
                        Some(place) => self.reveal(place),
                        None => self.section = Section::Keys,
                    }
                }
            }
            if self.pick.as_ref().is_some_and(|p| p.waiting.is_some()) {
                ui.add_space(8.0);
                ui.label(RichText::new("Ждём системное окно выбора файла…").size(12.5).color(theme::TEXT_DIM));
                if ui.small_button("Встроенный выбор").on_hover_text("Если системное окно так и не появилось").clicked() {
                    self.portal_failed = true;
                    self.open_browser();
                }
            }
            if let Some((text, color, at)) = &self.toast {
                if at.elapsed() < Duration::from_secs(6) {
                    ui.add_space(12.0);
                    ui.label(RichText::new(shorten(text, 110)).size(13.0).color(*color)).on_hover_text(text.as_str());
                } else {
                    self.toast = None;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let save = ui.add_enabled(dirty, theme::primary_button(format!("{}  Сохранить", icon::SAVE)));
                if save.on_hover_text("Ctrl+S").clicked() {
                    self.save();
                }
                let revert = ui.add_enabled(dirty, egui::Button::new("Вернуть сохранённое"));
                if revert.on_hover_text("Забыть все правки после последнего сохранения").clicked() {
                    self.revert();
                }
                if dirty {
                    ui.label(RichText::new("● есть несохранённое").size(12.5).color(theme::WARN));
                }
            });
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(browser) = &mut self.browser {
            let modal = egui::Modal::new(Id::unique("file-browser")).show(ctx, |ui| browser.ui(ui));
            match modal.inner {
                Some(files::Outcome::Chosen(path)) => {
                    self.browser = None;
                    self.finish_pick(path);
                }
                Some(files::Outcome::Cancelled) => {
                    self.last_dir = self.browser.take().map(|b| b.dir().to_path_buf());
                    self.pick = None;
                }
                None if modal.should_close() => {
                    self.browser = None;
                    self.pick = None;
                }
                None => {}
            }
        }
        let Some(dialog) = &mut self.dialog else { return };
        let names: Vec<String> = self.cfg.page.keys().cloned().collect();
        let mut close = false;
        type Action = Box<dyn FnOnce(&mut App)>;
        let mut action: Option<Action> = None;
        let modal = egui::Modal::new(Id::unique("dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            match dialog {
                Dialog::NewPage(name) => {
                    ui.heading("Новая страница");
                    let err = edit::page_name_error(name, &names, None);
                    let enter = name_input(ui, name, err.as_deref());
                    ui.horizontal(|ui| {
                        if (ui.add_enabled(err.is_none(), theme::primary_button("Создать")).clicked() || enter) && err.is_none() {
                            let name = name.trim().to_string();
                            action = Some(Box::new(move |app: &mut App| {
                                app.history.split();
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
                    let err = edit::page_name_error(new, &names, Some(old));
                    let enter = name_input(ui, new, err.as_deref());
                    ui.horizontal(|ui| {
                        if (ui.add_enabled(err.is_none(), theme::primary_button("Переименовать")).clicked() || enter) && err.is_none() {
                            let (old, new) = (old.clone(), new.trim().to_string());
                            action = Some(Box::new(move |app: &mut App| {
                                app.history.split();
                                edit::rename_page(&mut app.cfg, &old, &new);
                                if app.page == old {
                                    app.page = new;
                                }
                            }));
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Delete(name) => {
                    ui.heading(format!("Удалить «{name}»?"));
                    theme::hint(ui, "Плитки страницы пропадут, кнопки, ведущие на неё, перестанут переключать страницу. Ctrl+Z вернёт всё как было.");
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::danger_button("Удалить")).clicked() {
                            let name = name.clone();
                            action = Some(Box::new(move |app: &mut App| {
                                app.history.split();
                                if let Some(next) = edit::delete_page(&mut app.cfg, &name)
                                    && app.page == name
                                {
                                    app.set_page(next);
                                }
                            }));
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::NewScript(name) => {
                    ui.heading("Новый скрипт");
                    let err = edit::page_name_error(name, &[], None);
                    let enter = name_input(ui, name, err.as_deref());
                    theme::hint(ui, "Файл ляжет в папку scripts рядом с конфигом.");
                    ui.horizontal(|ui| {
                        if (ui.add_enabled(err.is_none(), theme::primary_button("Создать")).clicked() || enter) && err.is_none() {
                            let name = name.trim().to_string();
                            action = Some(Box::new(move |app: &mut App| app.create_script(&name, crate::script::TEMPLATE)));
                            close = true;
                        }
                        if ui.button("Отмена").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Quit => {
                    ui.heading("Сохранить изменения?");
                    theme::hint(ui, "Если выйти без сохранения, правки пропадут, а панель останется как была.");
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button("Сохранить и выйти")).clicked() {
                            action = Some(Box::new(|app: &mut App| {
                                if app.save() {
                                    app.quitting = true;
                                }
                            }));
                            close = true;
                        }
                        if ui.button("Выйти без сохранения").clicked() {
                            action = Some(Box::new(|app: &mut App| app.quitting = true));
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
            if self.quitting {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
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

// ── Вспомогательное ──────────────────────────────────────────────────────────

/// Папка своего конфига: от неё считаются относительные пути картинок.
fn base_dir(source: &ConfigSource) -> PathBuf {
    source.user_path().parent().map(Path::to_path_buf).unwrap_or_default()
}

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
    let mut status = Status {
        running: true,
        known: true,
        panel: field("panel=") == "yes",
        sleeping: field("sleeping=") == "yes",
        page: s.split_once(" page=").map(|(_, p)| p.to_string()).unwrap_or_default(),
        scripts: field("scripts=").parse().ok(),
        script_errors: Vec::new(),
    };
    // Подробности — только когда есть что показать.
    if field("script_errors=").parse::<usize>().unwrap_or(0) > 0
        && let Ok(errors) = control::send("script-errors")
    {
        status.script_errors = errors.split('\t').filter(|e| !e.is_empty()).map(String::from).collect();
    }
    status
}

fn daemon_command(cmd: &str) {
    let cmd = cmd.to_string();
    thread::spawn(move || {
        if let Err(e) = control::send(&cmd) {
            eprintln!("{cmd}: {e:#}");
        }
    });
}

/// Запустить команду кнопки прямо из редактора — проверить, что она работает.
fn run_detached(cmd: &str) {
    let cmd = cmd.to_string();
    thread::spawn(move || {
        match std::process::Command::new(crate::shell()).arg("-c").arg(&cmd).stdin(std::process::Stdio::null()).spawn() {
            Ok(mut child) => {
                child.wait().ok();
            }
            Err(e) => eprintln!("{cmd}: {e}"),
        }
    });
}

/// Поле имени страницы. `true` — нажали Enter.
fn name_input(ui: &mut Ui, name: &mut String, err: Option<&str>) -> bool {
    let r = ui.add(egui::TextEdit::singleline(name).hint_text("например: media").desired_width(f32::INFINITY));
    r.request_focus();
    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    match err {
        Some(e) if !name.is_empty() => {
            ui.label(RichText::new(e).size(12.0).color(theme::ERR));
        }
        _ => {
            ui.label(RichText::new(" ").size(12.0));
        }
    }
    enter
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
        Ok("scripts") => Section::Scripts,
        _ => Section::Keys,
    }
}

/// Для снимков при разработке: `VOIDPANEL_SELECT=key:7`, `side:1`, `span:0` или `keys:5,6,7`.
fn selection_from_env() -> Option<Selection> {
    let v = std::env::var("VOIDPANEL_SELECT").ok()?;
    let (kind, n) = v.split_once(':')?;
    if kind == "keys" {
        let keys: Vec<Target> = n.split(',').filter_map(|k| k.parse().ok()).filter(|&k| k < KEY_COUNT).map(Target::Key).collect();
        return (!keys.is_empty()).then_some(Selection::Tiles(keys));
    }
    let n: u8 = n.parse().ok()?;
    match kind {
        "key" if n < KEY_COUNT => Some(Selection::Tiles(vec![Target::Key(n)])),
        "side" if n < SIDE_TILES => Some(Selection::Tiles(vec![Target::Side(n)])),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_walk_the_panel() {
        assert_eq!(step(Target::Key(0), -1, 0), None);
        assert_eq!(step(Target::Key(4), 1, 0), Some(Target::Side(0)));
        assert_eq!(step(Target::Side(1), -1, 0), Some(Target::Key(9)));
        assert_eq!(step(Target::Key(7), 0, 1), Some(Target::Key(12)));
        assert_eq!(step(Target::Side(2), 0, 1), None);
    }
}
