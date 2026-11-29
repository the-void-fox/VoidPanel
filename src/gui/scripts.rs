//! Раздел «Скрипты»: какие скрипты подключены, редактор с подсветкой и проверкой,
//! проверка нажатиями через работающий демон и справка по функциям.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{self, Color32, FontId, RichText, TextBuffer, TextFormat, Ui, Vec2, text::LayoutJob};

use super::{
    App, Dialog, Section, base_dir,
    inspector::{PickFor, card},
    theme::{self, icon},
};
use crate::{
    config::{Config, resolve},
    panel::{COLS, KEY_COUNT},
    script,
};

/// Скрипт, открытый в редакторе.
pub(super) struct ScriptEdit {
    /// Как он записан в конфиге (по этому выбирается строка в списке).
    pub entry: PathBuf,
    /// Где файл на самом деле.
    pub path: PathBuf,
    pub text: String,
    /// Что лежит на диске.
    pub saved: String,
    /// Для какого текста посчитана проверка.
    checked: String,
    check: Result<Vec<String>, String>,
}

impl ScriptEdit {
    fn open(entry: PathBuf, base: &Path) -> Self {
        let path = resolve(base, &entry);
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        Self { entry, path, saved: text.clone(), checked: String::new(), check: Ok(Vec::new()), text }
    }

    pub fn dirty(&self) -> bool {
        self.text != self.saved
    }

    fn recheck(&mut self) {
        if self.checked != self.text {
            self.check = script::check(&self.text);
            self.checked = self.text.clone();
        }
    }
}

impl App {
    pub(super) fn scripts_section(&mut self, ui: &mut Ui) {
        theme::page_header(ui, icon::CODE, "Скрипты", "Поведение на Rhai: жесты, таймеры, реакции на нажатия. Например, котика можно погладить.");
        // Сразу открыть первый скрипт — обычно он один.
        if self.script_edit.is_none()
            && let Some(first) = self.cfg.scripts.first().cloned()
        {
            self.open_script(first);
        }
        self.scripts_list(ui);
        if self.script_edit.is_some() {
            self.script_editor(ui);
        }
        self.script_tester(ui);
        script_help(ui);
    }

    fn scripts_list(&mut self, ui: &mut Ui) {
        let base = base_dir(&self.source);
        let status = self.status.clone();
        let mut open = None;
        let mut detach = None;
        card(ui, "Подключённые", |ui| {
            if self.cfg.scripts.is_empty() {
                theme::hint(ui, "Скриптов пока нет. Начни с котика из примера или с пустого скрипта.");
            }
            for (i, entry) in self.cfg.scripts.iter().enumerate() {
                let path = resolve(&base, entry);
                let selected = self.script_edit.as_ref().is_some_and(|e| e.entry == *entry);
                ui.horizontal(|ui| {
                    // Как в конфиге: два «cat.rhai» из разных папок так не спутать.
                    let name = entry.display();
                    if ui.selectable_label(selected, format!("{}  {name}", icon::CODE)).on_hover_text(path.display().to_string()).clicked() {
                        open = Some(entry.clone());
                    }
                    if !path.exists() {
                        ui.label(RichText::new("файла нет").size(12.5).color(theme::ERR));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::icon_button(ui, true, icon::CLOSE, "Отключить (файл останется)").clicked() {
                            detach = Some(i);
                        }
                    });
                });
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button(format!("{}  Новый", icon::PLUS)).clicked() {
                    self.dialog = Some(Dialog::NewScript(String::new()));
                }
                let cat = ui.button("≽^•⩊•^≼  Котик из примера");
                if cat.on_hover_text("Погладь котика на странице сна — он замурлычет. Пример подстроится под твою растяжку-котика.").clicked() {
                    let text = adapt_cat_example(&self.cfg);
                    self.create_script("cat", &text);
                }
                if ui.button(format!("{}  Подключить файл…", icon::FOLDER)).clicked() {
                    self.start_pick(PickFor::Script);
                }
            });
            if let Some(count) = status.scripts.filter(|_| status.running) {
                ui.add_space(4.0);
                if status.script_errors.is_empty() {
                    theme::hint(ui, &format!("В демоне работает скриптов: {count}."));
                } else {
                    for e in &status.script_errors {
                        theme::notice(ui, theme::ERR, icon::ALERT, e);
                    }
                }
            }
        });
        if let Some(entry) = open {
            self.open_script(entry);
        }
        if let Some(i) = detach {
            self.history.split();
            let entry = self.cfg.scripts.remove(i);
            if self.script_edit.as_ref().is_some_and(|e| e.entry == entry) && !self.script_dirty() {
                self.script_edit = None;
            }
        }
    }

    fn script_editor(&mut self, ui: &mut Ui) {
        let Some(edit) = &mut self.script_edit else { return };
        edit.recheck();
        let title = format!("Редактор — {}", edit.entry.display());
        let mut save = false;
        let mut revert = false;
        card(ui, &title, |ui| {
            let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, wrap: f32| -> Arc<egui::Galley> {
                let mut job = highlight(buf.as_str());
                job.wrap.max_width = wrap;
                ui.ctx().fonts_mut(|f| f.layout_job(job))
            };
            egui::ScrollArea::vertical().max_height(460.0).id_salt("script-editor").show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(&mut edit.text).code_editor().desired_rows(20).desired_width(f32::INFINITY).layouter(&mut layouter));
            });
            ui.add_space(4.0);
            match &edit.check {
                Err(e) => theme::notice(ui, theme::ERR, icon::ALERT, e),
                Ok(warnings) if !warnings.is_empty() => warnings.iter().for_each(|w| theme::notice(ui, theme::WARN, icon::INFO, w)),
                Ok(_) => {
                    ui.label(RichText::new("✓ без ошибок в синтаксисе").size(12.5).color(theme::OK));
                }
            }
            ui.horizontal(|ui| {
                let dirty = edit.dirty();
                if ui.add_enabled(dirty, theme::primary_button(format!("{}  Сохранить", icon::SAVE))).on_hover_text("Ctrl+S").clicked() {
                    save = true;
                }
                if ui.add_enabled(dirty, egui::Button::new("Вернуть")).clicked() {
                    revert = true;
                }
                if dirty {
                    ui.label(RichText::new("● не сохранено").size(12.5).color(theme::WARN));
                }
            });
        });
        if save {
            self.save();
        }
        if revert {
            self.revert_script();
        }
    }

    /// Кнопки 0–14: нажатие уходит работающему демону — как с панели.
    fn script_tester(&mut self, ui: &mut Ui) {
        let running = self.status.running;
        let unsaved = self.dirty();
        card(ui, "Проверка", |ui| {
            theme::hint(ui, "Нажатия уходят работающему демону, будто нажали на панели: срабатывают скрипты и команды. Смотри на саму панель.");
            if unsaved {
                theme::hint(ui, "Сначала сохрани — демон работает с файлами на диске.");
            }
            ui.add_space(4.0);
            let size = Vec2::splat(40.0);
            for row in 0..KEY_COUNT / COLS {
                ui.horizontal(|ui| {
                    for col in 0..COLS {
                        let key = row * COLS + col;
                        let b = egui::Button::new(RichText::new(key.to_string()).size(14.0)).min_size(size);
                        if ui.add_enabled(running, b).on_disabled_hover_text("Демон не запущен").clicked() {
                            super::daemon_command(&format!("press {key}"));
                        }
                    }
                });
            }
        });
    }

    pub(super) fn script_dirty(&self) -> bool {
        self.script_edit.as_ref().is_some_and(ScriptEdit::dirty)
    }

    /// Записать открытый скрипт. Демон заметит правку файла и перечитает всё сам.
    pub(super) fn save_script(&mut self) -> bool {
        let Some(edit) = &mut self.script_edit else { return true };
        match super::write_atomically(&edit.path, &edit.text) {
            Ok(()) => {
                edit.saved = edit.text.clone();
                true
            }
            Err(e) => {
                let msg = format!("Скрипт не записан: {e:#}");
                self.toast(msg, theme::ERR);
                false
            }
        }
    }

    pub(super) fn revert_script(&mut self) {
        if let Some(edit) = &mut self.script_edit {
            edit.text = edit.saved.clone();
        }
    }

    fn open_script(&mut self, entry: PathBuf) {
        if self.script_edit.as_ref().is_some_and(|e| e.entry == entry) {
            return;
        }
        if self.script_dirty() && !self.save_script() {
            return;
        }
        self.script_edit = Some(ScriptEdit::open(entry, &base_dir(&self.source)));
    }

    /// Подключить файл к конфигу (путь — от папки конфига, если файл внутри неё) и открыть.
    pub(super) fn attach_script(&mut self, path: PathBuf) {
        let base = base_dir(&self.source);
        let entry = path.strip_prefix(&base).map(Path::to_path_buf).unwrap_or(path);
        if !self.cfg.scripts.contains(&entry) {
            self.history.split();
            self.cfg.scripts.push(entry.clone());
        }
        self.section = Section::Scripts;
        self.open_script(entry);
    }

    /// Новый файл в `scripts/` рядом с конфигом: имя занято — `имя-2`, `имя-3`…
    pub(super) fn create_script(&mut self, name: &str, text: &str) {
        let dir = base_dir(&self.source).join("scripts");
        let free = std::iter::once(format!("{name}.rhai")).chain((2..).map(|i| format!("{name}-{i}.rhai"))).find(|f| !dir.join(f).exists());
        let Some(file) = free else { return };
        let path = dir.join(file);
        match super::write_atomically(&path, text) {
            Ok(()) => {
                self.attach_script(path);
                self.toast("Скрипт создан. Сохрани конфиг, чтобы демон его подключил", theme::OK);
            }
            Err(e) => self.toast(format!("Не удалось создать скрипт: {e:#}"), theme::ERR),
        }
    }
}

/// Пример с котиком, подогнанный под растяжку на странице сна: её места, кадр
/// и куда ведёт нажатие. Без такой растяжки — пример как есть.
pub(super) fn adapt_cat_example(cfg: &Config) -> String {
    let example = script::EXAMPLE_CAT.to_string();
    let page_name = cfg.sleep.as_ref().map_or("sleep", |s| s.page.as_str());
    let Some(span) = cfg.page.get(page_name).and_then(|p| p.span.iter().find(|s| !s.keys.is_empty())) else { return example };
    let Some(frame) = span.parts().into_iter().next() else { return example };
    // Гладят по ряду, где у котика больше всего мест.
    let row_of = |k: &u8| k / COLS;
    let best_row = (0..3).max_by_key(|r| span.keys.iter().filter(|k| row_of(k) == *r).count()).unwrap_or(1);
    let mut row: Vec<u8> = span.keys.iter().copied().filter(|k| row_of(k) == best_row).collect();
    row.sort_unstable();
    // Мурчание: глаза «•» → «≧ ≦» и «˘ ˘».
    let eyes = |first: &str, second: &str| {
        let mut n = 0;
        frame
            .iter()
            .map(|part| {
                part.chars()
                    .map(|c| {
                        if c != '•' {
                            return c.to_string();
                        }
                        n += 1;
                        if n == 1 { first.to_string() } else { second.to_string() }
                    })
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let happy = [eyes("≧", "≦"), eyes("˘", "˘")];
    // Сердечко — над серединой ряда (или под ней), если там не котик.
    let middle = row[row.len() / 2];
    let heart = [middle.checked_sub(COLS), Some(middle + COLS)].into_iter().flatten().find(|k| *k < KEY_COUNT && !span.keys.contains(k)).unwrap_or(middle);
    let tap = span.page.clone().unwrap_or_else(|| cfg.start_page.clone());
    let list = |v: &[u8]| v.iter().map(u8::to_string).collect::<Vec<_>>().join(", ");
    let replace = |text: String, name: &str, value: String| {
        text.lines()
            .map(|l| match l.strip_prefix(&format!("const {name} = ")) {
                Some(rest) => {
                    let comment = rest.find("//").map(|i| &rest[i..]).unwrap_or("");
                    let decl = format!("const {name} = {value};");
                    if comment.is_empty() { decl } else { format!("{decl:<46} {comment}") }
                }
                None => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    };
    let text = replace(example, "PAGE", format!("{page_name:?}"));
    let text = replace(text, "ROW", format!("[{}]", list(&row)));
    let text = replace(text, "CAT", format!("[{}]", list(&span.keys)));
    let text = replace(text, "HAPPY", format!("[{:?}, {:?}]", happy[0], happy[1]));
    let text = replace(text, "HEART", heart.to_string());
    replace(text, "TAP", format!("{tap:?}"))
}

/// Подсветка Rhai: комментарии, строки, числа, ключевые слова и функции VoidPanel.
fn highlight(text: &str) -> LayoutJob {
    const KEYWORDS: &[&str] = &[
        "fn", "let", "const", "if", "else", "return", "true", "false", "for", "in", "while", "loop", "break", "continue", "this", "switch",
        "do", "until", "try", "catch", "throw", "global",
    ];
    const BUILTINS: &[&str] = &[
        "set", "span", "reset", "page", "sleeping", "sleep", "wake", "run", "output", "after", "cancel", "swipe", "sequence", "taps",
        "random", "print", "debug", "init", "on_press", "on_page", "on_sleep", "on_wake",
    ];
    let font = FontId::monospace(13.0);
    let color = |c: Color32| TextFormat { font_id: font.clone(), color: c, ..Default::default() };
    let (plain, comment, string, number, keyword, builtin) = (
        color(theme::TEXT),
        color(theme::TEXT_FAINT),
        color(Color32::from_rgb(0x9E, 0xCE, 0x6A)),
        color(Color32::from_rgb(0xE2, 0xB0, 0x4A)),
        color(Color32::from_rgb(0xC0, 0x9B, 0xF0)),
        color(Color32::from_rgb(0x82, 0xAA, 0xFF)),
    );
    let mut job = LayoutJob::default();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let end_of = |i: usize| chars.get(i).map_or(text.len(), |(b, _)| *b);
    let mut i = 0;
    while i < chars.len() {
        let (start, c) = chars[i];
        let next = chars.get(i + 1).map(|(_, c)| *c);
        let (len, fmt) = if c == '/' && next == Some('/') {
            let n = chars[i..].iter().take_while(|(_, c)| *c != '\n').count();
            (n, &comment)
        } else if c == '/' && next == Some('*') {
            let rest = &text[start..];
            let n = rest.find("*/").map_or(rest.chars().count(), |e| rest[..e + 2].chars().count());
            (n, &comment)
        } else if c == '"' || c == '`' || c == '\'' {
            let mut n = 1;
            while let Some((_, d)) = chars.get(i + n) {
                n += 1;
                if *d == '\\' {
                    n += 1;
                } else if *d == c {
                    break;
                }
            }
            (n.min(chars.len() - i), &string)
        } else if c.is_ascii_digit() {
            (chars[i..].iter().take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '.' || *c == '_').count(), &number)
        } else if c.is_alphabetic() || c == '_' {
            let n = chars[i..].iter().take_while(|(_, c)| c.is_alphanumeric() || *c == '_').count();
            let word = &text[start..end_of(i + n)];
            let fmt = if KEYWORDS.contains(&word) {
                &keyword
            } else if BUILTINS.contains(&word) {
                &builtin
            } else {
                &plain
            };
            (n, fmt)
        } else {
            (1, &plain)
        };
        let len = len.max(1);
        job.append(&text[start..end_of(i + len)], 0.0, fmt.clone());
        i += len;
    }
    job
}

/// Справка: обработчики и функции — то же, что в README.
fn script_help(ui: &mut Ui) {
    card(ui, "Справка", |ui| {
        let rows: &[(&str, &str)] = &[
            ("init()", "при загрузке и после каждого перечитывания конфига"),
            ("on_press(key)", "нажатие кнопки 0–14; вернуть true — нажатие «съедено»"),
            ("on_page(name)", "открылась страница"),
            ("on_sleep(), on_wake()", "панель уснула, проснулась"),
            ("set(key, #{ text, icon, image, zoom, offset, recolor, … })", "вид места поверх конфига; () убирает поле"),
            ("set(key, \"текст\")", "то же, только текст"),
            ("span(keys, #{ text, delays, size, background, foreground })", "текст на несколько мест; text — строка или кадры"),
            ("reset(key), reset()", "вернуть вид из конфига"),
            ("page(), page(\"main\")", "открытая страница, открыть другую"),
            ("sleeping(), sleep(), wake()", "спит ли панель, усыпить, разбудить"),
            ("run(\"команда\")", "запустить, не дожидаясь"),
            ("output(\"команда\")", "выполнить и вернуть вывод (ждёт до 2 с)"),
            ("after(мс, \"функция\"), after(мс, || …)", "вызвать через время; возвращает номер таймера"),
            ("cancel(номер)", "отменить таймер"),
            ("swipe(ряд, n, мс)", "последние n нажатий прошли подряд по ряду за мс"),
            ("sequence([5, 9, 5], мс)", "последние нажатия — ровно эти"),
            ("taps(key, n, мс)", "n нажатий одной кнопки подряд"),
            ("random(n)", "случайное число от 0 до n − 1"),
            ("print(…)", "строка в журнал демона"),
        ];
        egui::Grid::new("script-help").num_columns(2).spacing([14.0, 6.0]).show(ui, |ui| {
            for (f, what) in rows {
                ui.label(RichText::new(*f).monospace().size(12.0).color(theme::TEXT_STRONG));
                ui.label(RichText::new(*what).size(12.5).color(theme::TEXT_DIM));
                ui.end_row();
            }
        });
        ui.add_space(4.0);
        theme::hint(ui, "Места: кнопки 0–14, экранчик 15–17. Состояние — в this (this.count += 1), константы из начала скрипта — global::ИМЯ. Ошибки с номером строки — в журнале демона: journalctl --user -u voidpanel.");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Пример подстраивается под котика из семи мест (с ушками на 1 и 3).
    #[test]
    fn cat_example_adapts_to_the_users_cat() {
        let cfg: Config = toml::from_str(
            r#"
            start_page = "sleep"
            [sleep]
            page = "sleep"
            [[page.sleep.span]]
            keys = [5, 1, 6, 7, 8, 3, 9]
            text = ["≽ ^ • ⩊ • ^ ≼", "≽ ^ - ⩊ - ^ ≼"]
            delays = [4.0, 0.15]
            page = "main"
            [page.main.key.0]
            text = "x"
            "#,
        )
        .unwrap();
        let text = adapt_cat_example(&cfg);
        assert!(text.contains("const ROW = [5, 6, 7, 8, 9];"), "{text}");
        assert!(text.contains("const CAT = [5, 1, 6, 7, 8, 3, 9];"), "{text}");
        assert!(text.contains(r#"const HAPPY = ["≽ ^ ≧ ⩊ ≦ ^ ≼", "≽ ^ ˘ ⩊ ˘ ^ ≼"];"#), "{text}");
        assert!(text.contains("const HEART = 2;"), "{text}");
        assert!(text.contains(r#"const TAP = "main";"#), "{text}");
        assert!(script::check(&text).unwrap().is_empty());
        // Без растяжки на странице сна — пример как есть.
        let plain: Config = toml::from_str("[page.main.key.0]\ntext = \"x\"").unwrap();
        assert_eq!(adapt_cat_example(&plain), script::EXAMPLE_CAT);
    }

    #[test]
    fn highlight_keeps_every_character() {
        let src = "// котик\nconst ROW = [5, 6];\nfn on_press(key) { set(key, `${key}`); \"a\\\"b\" }\n";
        assert_eq!(highlight(src).text, src);
    }
}
