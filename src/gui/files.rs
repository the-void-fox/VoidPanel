//! Выбор картинки: системное окно через xdg-desktop-portal, а если его нет —
//! встроенный браузер (по мотивам VoidCanvas).
//!
//! Портал вызывается напрямую через zbus. Библиотеки вроде rfd ищут `libdbus-1.so`
//! во время работы, а на NixOS её нет в стандартных путях — окно тогда молча не
//! открывается. Здесь D-Bus на чистом Rust, так что работает везде, где есть портал.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use eframe::egui::{self, Align, Button, ColorImage, Key, Layout, RichText, ScrollArea, TextEdit, TextureHandle, TextureOptions, Ui, Vec2, vec2};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::theme::{self, icon};

/// Что можно поставить на плитку.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Что выбираем: от этого — фильтр, заголовок и превью.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Image,
    Script,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Image => "Картинка для плитки",
            Kind::Script => "Скрипт на Rhai",
        }
    }

    fn filter_name(self) -> &'static str {
        match self {
            Kind::Image => "Картинки",
            Kind::Script => "Скрипты Rhai",
        }
    }

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Kind::Image => IMAGE_EXTENSIONS,
            Kind::Script => &["rhai"],
        }
    }

    fn matches(self, p: &Path) -> bool {
        p.extension().and_then(|e| e.to_str()).is_some_and(|e| self.extensions().iter().any(|x| e.eq_ignore_ascii_case(x)))
    }
}

// ── Системное окно (портал) ──────────────────────────────────────────────────

/// Открытое системное окно — чтобы закрыть его, если человек ушёл во встроенный выбор.
/// Закрыть запрос может только тот, кто его открыл, поэтому храним и соединение.
#[derive(Clone, Default)]
pub struct PortalRequest(Arc<Mutex<Option<(zbus::blocking::Connection, OwnedObjectPath)>>>);

impl PortalRequest {
    pub fn close(&self) {
        let Some((conn, path)) = self.0.lock().ok().and_then(|mut r| r.take()) else { return };
        std::thread::spawn(move || {
            let r = conn.call_method(Some("org.freedesktop.portal.Desktop"), path.as_str(), Some("org.freedesktop.portal.Request"), "Close", &());
            if let Err(e) = r {
                eprintln!("не удалось закрыть системное окно выбора: {e}");
            }
        });
    }

    fn set(&self, value: Option<(zbus::blocking::Connection, OwnedObjectPath)>) {
        if let Ok(mut r) = self.0.lock() {
            *r = value;
        }
    }
}

/// Спрашивает файл у портала и ждёт ответа (вызывать в отдельном потоке).
/// `Ok(None)` — человек закрыл окно, `Err` — портала нет или он не ответил как надо.
pub fn portal_pick(kind: Kind, start: Option<&Path>, open: &PortalRequest) -> Result<Option<PathBuf>, String> {
    let title = kind.title();
    let fail = |what: &str, e: zbus::Error| format!("{what}: {e}");
    let conn = zbus::blocking::Connection::session().map_err(|e| fail("нет сессионной шины D-Bus", e))?;
    let unique = conn.unique_name().ok_or("у соединения нет имени")?.as_str().trim_start_matches(':').replace('.', "_");
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let token = format!("voidpanel_{}_{nonce}", std::process::id());
    let expected = format!("/org/freedesktop/portal/desktop/request/{unique}/{token}");

    // Подписываемся на ответ до вызова: иначе быстрый ответ можно пропустить.
    let request = |path: &str| {
        zbus::blocking::proxy::Builder::<zbus::blocking::Proxy>::new(&conn)
            .destination("org.freedesktop.portal.Desktop")?
            .path(path.to_owned())?
            .interface("org.freedesktop.portal.Request")?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
    };
    let expected_request = request(&expected).map_err(|e| fail("портал", e))?;
    let mut responses = expected_request.receive_signal("Response").map_err(|e| fail("портал", e))?;

    let chooser = zbus::blocking::Proxy::new(&conn, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.FileChooser")
        .map_err(|e| fail("портал выбора файлов", e))?;
    let globs: Vec<(u32, String)> = kind.extensions().iter().map(|e| (0u32, format!("*.{e}"))).collect();
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("accept_label", Value::from("Выбрать"));
    options.insert("modal", Value::from(true));
    options.insert("multiple", Value::from(false));
    options.insert("filters", Value::new(vec![(kind.filter_name().to_string(), globs)]));
    if let Some(dir) = start {
        let mut bytes = dir.as_os_str().as_bytes().to_vec();
        bytes.push(0);
        options.insert("current_folder", Value::new(bytes));
    }
    let handle: OwnedObjectPath = chooser.call("OpenFile", &("", title, options)).map_err(|e| fail("портал выбора файлов", e))?;
    open.set(Some((conn.clone(), handle.clone())));

    // Старые порталы не учитывают handle_token — тогда слушаем путь, который вернули.
    let other;
    if handle.as_str() != expected {
        other = request(handle.as_str()).map_err(|e| fail("портал", e))?;
        responses = other.receive_signal("Response").map_err(|e| fail("портал", e))?;
    }
    let msg = responses.next();
    open.set(None);
    let msg = msg.ok_or("портал закрыл соединение, не ответив")?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = msg.body().deserialize().map_err(|e| fail("ответ портала", e))?;
    match code {
        0 => {
            let uris: Vec<String> = results
                .get("uris")
                .and_then(|v| v.try_clone().ok())
                .and_then(|v| Vec::<String>::try_from(v).ok())
                .unwrap_or_default();
            Ok(uris.first().and_then(|u| uri_to_path(u)))
        }
        1 => Ok(None),
        _ => Err("портал не смог показать окно".into()),
    }
}

/// `file:///home/me/%D0%BA%D0%BE%D1%82.png` → `/home/me/кот.png`.
fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // Хост (`file://localhost/…`) — до первого «/».
    let path = &rest[rest.find('/')?..];
    let mut bytes = Vec::with_capacity(path.len());
    let mut it = path.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = [it.next()?, it.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(b);
        }
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

// ── Встроенный браузер ───────────────────────────────────────────────────────

pub enum Outcome {
    Chosen(PathBuf),
    Cancelled,
}

/// Окно выбора файла: места и дерево папок слева, содержимое папки посередине,
/// превью справа (картинка или начало скрипта).
pub struct FileBrowser {
    kind: Kind,
    dir: PathBuf,
    /// Имя выбранного файла (или путь, абсолютный либо от `dir`).
    name: String,
    /// Сначала папки, потом подходящие файлы: (имя, папка ли).
    entries: Vec<(String, bool)>,
    error: Option<String>,
    path_input: String,
    places: Vec<(&'static str, &'static str, PathBuf)>,
    open: HashSet<PathBuf>,
    subfolders: HashMap<PathBuf, Vec<PathBuf>>,
    /// Папку сменили: список — к началу, дерево — к ней.
    moved: bool,
    reveal: bool,
    tree_view: (f32, f32),
    thumb: Option<(PathBuf, Option<TextureHandle>)>,
    /// Начало выбранного скрипта.
    peek: Option<(PathBuf, String)>,
}

const SIZE: Vec2 = vec2(860.0, 380.0);
const SIDEBAR: f32 = 210.0;
const PREVIEW: f32 = 170.0;
const INDENT: f32 = 12.0;

impl FileBrowser {
    /// `current` — картинка, которая уже стоит на плитке: откроемся рядом с ней.
    pub fn new(kind: Kind, current: Option<&Path>, last_dir: Option<&Path>) -> Self {
        let places = places();
        let near = current.and_then(Path::parent).map(Path::to_path_buf);
        let pictures = places.iter().find(|(_, name, _)| *name == "Картинки" && kind == Kind::Image).map(|(_, _, p)| p.clone());
        let dir = [near, last_dir.map(Path::to_path_buf), pictures, home_dir()]
            .into_iter()
            .flatten()
            .find(|d| d.is_dir())
            .unwrap_or_else(|| PathBuf::from("/"));
        let mut b = Self {
            kind,
            dir: PathBuf::new(),
            name: current.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            entries: Vec::new(),
            error: None,
            path_input: String::new(),
            places,
            open: HashSet::new(),
            subfolders: HashMap::new(),
            moved: false,
            reveal: false,
            tree_view: (0.0, 0.0),
            thumb: None,
            peek: None,
        };
        b.enter(dir);
        b
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn refresh(&mut self) {
        self.path_input = self.dir.to_string_lossy().into_owned();
        self.error = None;
        self.entries = match read_folder(&self.dir) {
            Ok(entries) => entries.into_iter().filter(|(name, is_dir)| *is_dir || self.kind.matches(Path::new(name))).collect(),
            Err(e) => {
                self.error = Some(format!("Папка не читается: {e}"));
                Vec::new()
            }
        };
        let subfolders = self.entries.iter().filter(|(_, d)| *d).map(|(n, _)| self.dir.join(n)).collect();
        self.subfolders.insert(self.dir.clone(), subfolders);
    }

    fn enter(&mut self, dir: PathBuf) {
        self.dir = std::fs::canonicalize(&dir).unwrap_or(dir);
        self.moved = true;
        self.reveal = true;
        let ancestors: Vec<PathBuf> = self.dir.ancestors().skip(1).map(Path::to_path_buf).collect();
        for folder in ancestors {
            self.read_subfolders(&folder);
            self.open.insert(folder);
        }
        self.refresh();
    }

    fn read_subfolders(&mut self, folder: &Path) {
        if self.subfolders.contains_key(folder) {
            return;
        }
        let subs = read_folder(folder).map(|e| e.into_iter().filter(|(_, d)| *d).map(|(n, _)| folder.join(n)).collect()).unwrap_or_default();
        self.subfolders.insert(folder.to_path_buf(), subs);
    }

    fn toggle(&mut self, folder: PathBuf) {
        if !self.open.remove(&folder) {
            self.read_subfolders(&folder);
            self.open.insert(folder);
        }
    }

    /// Дерево сверху вниз: (глубина, папка).
    fn tree_rows(&self) -> Vec<(usize, &Path)> {
        let mut rows = Vec::new();
        let root = Path::new("/");
        let mut stack = vec![(0, root)];
        while let Some((depth, folder)) = stack.pop() {
            rows.push((depth, folder));
            if self.open.contains(folder)
                && let Some(subs) = self.subfolders.get(folder)
            {
                stack.extend(subs.iter().rev().map(|s| (depth + 1, s.as_path())));
            }
        }
        rows
    }

    fn target(&self) -> PathBuf {
        let name = Path::new(self.name.trim());
        if name.is_absolute() { name.to_path_buf() } else { self.dir.join(name) }
    }

    /// Первые строки выбранного скрипта.
    fn peek(&mut self) -> Option<&str> {
        let target = self.target();
        if self.peek.as_ref().is_none_or(|(p, _)| *p != target) {
            let text = (target.is_file() && self.kind.matches(&target))
                .then(|| std::fs::read_to_string(&target).ok())
                .flatten()
                .map(|t| t.lines().take(18).collect::<Vec<_>>().join("\n"))
                .unwrap_or_default();
            self.peek = Some((target, text));
        }
        self.peek.as_ref().map(|(_, t)| t.as_str()).filter(|t| !t.is_empty())
    }

    /// Превью выбранного файла: читается один раз при выборе.
    fn thumbnail(&mut self, ctx: &egui::Context) -> Option<&TextureHandle> {
        let target = self.target();
        if self.thumb.as_ref().is_none_or(|(p, _)| *p != target) {
            let tex = (target.is_file() && Kind::Image.matches(&target))
                .then(|| image::ImageReader::open(&target).ok()?.with_guessed_format().ok()?.decode().ok())
                .flatten()
                .map(|img| {
                    let img = img.thumbnail(PREVIEW as u32 * 2, PREVIEW as u32 * 2).into_rgba8();
                    let ci = ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                    ctx.load_texture("file-browser-thumb", ci, TextureOptions::LINEAR)
                });
            self.thumb = Some((target, tex));
        }
        self.thumb.as_ref().and_then(|(_, t)| t.as_ref())
    }

    pub fn ui(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let mut outcome = None;
        let moved = std::mem::take(&mut self.moved);
        ui.set_width(SIZE.x);
        ui.heading(self.kind.title());
        ui.add_space(6.0);

        let mut enter = None;
        ui.horizontal(|ui| {
            let up = self.dir.parent().map(Path::to_path_buf);
            let up_key = ui.input(|i| i.modifiers.alt && i.key_pressed(Key::ArrowUp))
                || (!ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(Key::Backspace)));
            if theme::icon_button(ui, up.is_some(), icon::UP, "Папка выше (Backspace)").clicked() || up_key {
                enter = up;
            }
            let edit = ui.add(TextEdit::singleline(&mut self.path_input).desired_width(f32::INFINITY));
            if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let dir = PathBuf::from(self.path_input.trim());
                if dir.is_dir() {
                    enter = Some(dir);
                } else {
                    self.error = Some("Такой папки нет".into());
                }
            }
        });

        let row_h = (ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y).max(ui.spacing().interact_size.y);
        let row_step = row_h + ui.spacing().item_spacing.y;
        let mut toggle = None;
        let ctx = ui.ctx().clone();
        ui.allocate_ui_with_layout(SIZE, Layout::left_to_right(Align::Min), |ui| {
            let pane = |ui: &mut Ui, width: f32, contents: &mut dyn FnMut(&mut Ui)| {
                egui::Frame::NONE.fill(theme::BG).stroke(egui::Stroke::new(1.0, theme::BORDER)).corner_radius(6).inner_margin(4).show(ui, |ui| {
                    ui.set_width(width - 10.0);
                    ui.set_height(SIZE.y - 10.0);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    ui.vertical(contents);
                });
            };

            pane(ui, SIDEBAR, &mut |ui| {
                for (ic, place, folder) in &self.places {
                    let b = Button::selectable(*folder == self.dir, format!("{ic}  {place}")).frame_when_inactive(false).min_size(vec2(ui.available_width(), row_h));
                    if ui.add(b).on_hover_text(folder.to_string_lossy()).clicked() {
                        enter = Some(folder.clone());
                    }
                }
                if !self.places.is_empty() {
                    ui.separator();
                }
                let rows = self.tree_rows();
                let mut scroll = ScrollArea::vertical().id_salt("fb-tree").auto_shrink([false, false]);
                let (top, height) = self.tree_view;
                let revealed = self.reveal && height > 0.0;
                if revealed && let Some(row) = rows.iter().position(|(_, f)| *f == self.dir) {
                    let y = row as f32 * row_step;
                    if y < top || y + row_step > top + height {
                        scroll = scroll.vertical_scroll_offset((y - height / 2.0).max(0.0));
                    }
                }
                let shown = scroll.show_rows(ui, row_h, rows.len(), |ui, range| {
                    for &(depth, folder) in &rows[range] {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            ui.add_space(depth as f32 * INDENT);
                            let open = self.open.contains(folder);
                            let has_subs = self.subfolders.get(folder).is_none_or(|s| !s.is_empty());
                            let arrow = Button::new(RichText::new(if open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }).color(theme::TEXT_DIM))
                                .frame(false)
                                .min_size(vec2(14.0, row_h));
                            if ui.add_visible(has_subs, arrow).clicked() {
                                toggle = Some(folder.to_path_buf());
                            }
                            let name = folder.file_name().map_or_else(|| folder.to_string_lossy(), |n| n.to_string_lossy());
                            let ic = if depth == 0 { icon::DRIVE } else { icon::FOLDER };
                            let b = Button::selectable(folder == self.dir, format!("{ic}  {name}")).frame_when_inactive(false).min_size(vec2(ui.available_width(), row_h));
                            let r = ui.with_layout(Layout::top_down(Align::Min), |ui| ui.add(b)).inner;
                            if r.clicked() {
                                enter = Some(folder.to_path_buf());
                            }
                            if r.double_clicked() {
                                toggle = Some(folder.to_path_buf());
                            }
                        });
                    }
                });
                self.tree_view = (shown.state.clamped_offset().y, shown.inner_rect.height());
                self.reveal &= !revealed;
            });

            let list_w = ui.available_width() - PREVIEW - ui.spacing().item_spacing.x;
            pane(ui, list_w, &mut |ui| {
                let mut list = ScrollArea::vertical().id_salt("fb-list").auto_shrink([false, false]);
                if moved {
                    list = list.vertical_scroll_offset(0.0);
                }
                list.show_rows(ui, row_h, self.entries.len().max(1), |ui, range| {
                    if self.entries.is_empty() {
                        let empty = if self.kind == Kind::Image { "Здесь нет картинок" } else { "Здесь нет скриптов .rhai" };
                        ui.label(RichText::new(empty).color(theme::TEXT_FAINT));
                    }
                    for (name, is_dir) in self.entries.get(range).unwrap_or_default() {
                        let selected = !is_dir && self.name == *name;
                        let file_icon = if self.kind == Kind::Image { icon::IMAGE } else { icon::CODE };
                        let label = format!("{}  {name}", if *is_dir { icon::FOLDER } else { file_icon });
                        let r = ui.add(Button::selectable(selected, label).frame_when_inactive(false).min_size(vec2(ui.available_width(), row_h)));
                        if *is_dir {
                            if r.clicked() {
                                enter = Some(self.dir.join(name));
                            }
                        } else {
                            if r.clicked() {
                                self.name = name.clone();
                            }
                            if r.double_clicked() {
                                outcome = Some(Outcome::Chosen(self.dir.join(name)));
                            }
                        }
                    }
                });
            });

            pane(ui, PREVIEW, &mut |ui| {
                if self.kind == Kind::Script {
                    match self.peek() {
                        Some(text) => {
                            ui.label(RichText::new(text).monospace().size(10.5).color(theme::TEXT_DIM));
                        }
                        None => theme::hint(ui, "Выбери скрипт — здесь будет его начало"),
                    }
                    return;
                }
                ui.vertical_centered(|ui| match self.thumbnail(&ctx) {
                    Some(tex) => {
                        let size = tex.size_vec2();
                        let fit = (PREVIEW - 20.0) / size.x.max(size.y);
                        ui.add_space(6.0);
                        ui.add(egui::Image::new((tex.id(), size * fit)).corner_radius(4));
                        ui.label(RichText::new(format!("{}×{}", size.x as u32, size.y as u32)).size(12.0).color(theme::TEXT_FAINT));
                        theme::hint(ui, "На плитке — квадрат по центру");
                    }
                    None => {
                        ui.add_space(40.0);
                        ui.label(RichText::new(icon::IMAGE).size(36.0).color(theme::TEXT_FAINT));
                        theme::hint(ui, "Выбери картинку — здесь будет превью");
                    }
                });
            });
        });
        if let Some(folder) = toggle {
            self.toggle(folder);
        }
        if let Some(dir) = enter {
            self.enter(dir);
        }

        ui.add_space(6.0);
        let mut confirm = false;
        ui.horizontal(|ui| {
            ui.label("Файл");
            let name_edit = ui.add(TextEdit::singleline(&mut self.name).desired_width(SIZE.x - 260.0));
            confirm |= name_edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            confirm |= ui.add(theme::primary_button("Выбрать")).clicked();
            if ui.button("Отмена").clicked() {
                outcome = Some(Outcome::Cancelled);
            }
        });
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(theme::WARN));
        }
        if confirm {
            let target = self.target();
            if self.name.trim().is_empty() {
                self.error = Some("Выбери файл".into());
            } else if target.is_dir() {
                self.enter(target);
                self.name.clear();
            } else if !target.is_file() {
                self.error = Some("Такого файла нет".into());
            } else {
                outcome = Some(Outcome::Chosen(target));
            }
        }
        outcome
    }
}


fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Видимое содержимое папки: (имя, папка ли), сначала папки, внутри — по имени.
fn read_folder(dir: &Path) -> std::io::Result<Vec<(String, bool)>> {
    let mut entries: Vec<(String, bool)> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && entry.path().is_dir()));
            Some((name, is_dir))
        })
        .collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| natural_order(&a.0, &b.0)));
    Ok(entries)
}

/// Порядок, как читают люди: без учёта регистра и «кот2» раньше «кот10».
fn natural_order(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    let number = |chars: &mut std::iter::Peekable<std::str::Chars>| {
        let mut digits = String::new();
        while let Some(c) = chars.next_if(char::is_ascii_digit) {
            digits.push(c);
        }
        digits
    };
    loop {
        let order = match (a.peek(), b.peek()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (x, y) = (number(&mut a), number(&mut b));
                let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                x.len().cmp(&y.len()).then_with(|| x.cmp(y))
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                a.next();
                b.next();
                order
            }
        };
        if order.is_ne() {
            return order;
        }
    }
}

/// Домашняя папка и обычные папки в ней — где они есть. Названия берутся из
/// `user-dirs.dirs`: на русской системе «Картинки» — это `~/Изображения` или `~/Pictures`.
fn places() -> Vec<(&'static str, &'static str, PathBuf)> {
    let Some(home) = home_dir().and_then(|h| std::fs::canonicalize(h).ok()) else { return Vec::new() };
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let named = std::fs::read_to_string(config.join("user-dirs.dirs")).map(|t| user_dirs(&t, &home)).unwrap_or_default();
    let mut places = vec![(icon::HOME, "Домой", home.clone())];
    for (ic, place, key, fallback) in [
        (icon::PICTURES, "Картинки", "PICTURES", "Pictures"),
        (icon::DOWNLOADS, "Загрузки", "DOWNLOAD", "Downloads"),
        (icon::DOCUMENTS, "Документы", "DOCUMENTS", "Documents"),
        (icon::DESKTOP, "Рабочий стол", "DESKTOP", "Desktop"),
    ] {
        let folder = named.get(key).cloned().unwrap_or_else(|| home.join(fallback));
        if folder != home
            && let Ok(folder) = std::fs::canonicalize(folder)
            && folder.is_dir()
        {
            places.push((ic, place, folder));
        }
    }
    places
}

/// `XDG_PICTURES_DIR="$HOME/Изображения"` → `PICTURES` → `/home/me/Изображения`.
fn user_dirs(text: &str, home: &Path) -> HashMap<String, PathBuf> {
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.trim().split_once('=')?;
            let key = key.strip_prefix("XDG_")?.strip_suffix("_DIR")?;
            let value = value.trim().trim_matches('"');
            let folder = match value.strip_prefix("$HOME") {
                Some(rest) => home.join(rest.trim_start_matches('/')),
                None if value.starts_with('/') => PathBuf::from(value),
                None => return None,
            };
            Some((key.to_owned(), folder))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_decode() {
        assert_eq!(uri_to_path("file:///home/me/%D0%BA%D0%BE%D1%82%201.png"), Some(PathBuf::from("/home/me/кот 1.png")));
        assert_eq!(uri_to_path("file://localhost/tmp/a.gif"), Some(PathBuf::from("/tmp/a.gif")));
        assert_eq!(uri_to_path("https://example.com/a.png"), None);
        assert_eq!(uri_to_path("file:///bad%zz"), None);
    }

    #[test]
    fn names_sort_naturally() {
        let mut v = vec!["кот10.png", "Кот2.png", "кот1.png"];
        v.sort_by(|a, b| natural_order(a, b));
        assert_eq!(v, ["кот1.png", "Кот2.png", "кот10.png"]);
    }

    #[test]
    fn user_dirs_parse() {
        let dirs = user_dirs("XDG_PICTURES_DIR=\"$HOME/Изображения\"\n# x\nXDG_DOWNLOAD_DIR=\"/data/dl\"", Path::new("/home/me"));
        assert_eq!(dirs["PICTURES"], PathBuf::from("/home/me/Изображения"));
        assert_eq!(dirs["DOWNLOAD"], PathBuf::from("/data/dl"));
    }
}
