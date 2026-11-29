//! Правая панель: настройки выбранного — одной плитки, нескольких сразу или растяжки.

use std::path::Path;

use eframe::egui::{self, Color32, CornerRadius, Id, RichText, Sense, TextEdit, Ui, Vec2};
use image::Rgb;

use super::{
    App, Selection, edit,
    preview::Problem,
    theme::{self, icon},
};
use crate::{
    config::{Color, Literal, MAX_ZOOM, Place, Recolor, RuleConfig, SpanConfig, Theme, Threshold, TileConfig, WidgetKind},
    panel::{COLS, SLOTS, Target},
};

/// Для чего выбирают файл.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickFor {
    /// Картинка плитки.
    Tile,
    /// Картинка условия номер N.
    Rule(usize),
    /// Скрипт — подключить к конфигу.
    Script,
}

/// Общее для всех полей: список страниц (для «перейти на…»), тема (цвета по умолчанию),
/// датчики температуры, папка конфига (для путей картинок) и запрос на выбор картинки,
/// который выполнит приложение.
pub struct Env<'a> {
    pub pages: &'a [String],
    pub theme: &'a Theme,
    pub sensors: &'a [String],
    pub base: &'a Path,
    pub pick: &'a mut Option<PickFor>,
    /// Для площадки, где картинку двигают мышью.
    pub pad: Option<PadView>,
}

/// Что нужно площадке, где картинку двигают мышью.
#[derive(Clone, Copy)]
pub struct PadView {
    /// Плитка, как её нарисовало превью.
    pub rendered: egui::TextureId,
    /// Исходник картинки и его размер: пока превью догоняет правку, площадка рисует
    /// картинку сама — отклик сразу, а не после пересборки.
    pub source: Option<(egui::TextureId, Vec2)>,
    pub background: Color32,
    /// Превью уже показывает последнюю правку.
    pub settled: bool,
}

/// Действия, которым нужно всё приложение, — выполняются после отрисовки.
#[derive(Clone, Copy)]
enum Act {
    Copy,
    Paste,
    Clear,
    Merge,
    Split,
}

/// Значки для быстрого выбора: то, что чаще всего нужно на стрим-панели.
const ICONS: &[&str] = &[
    "🖥", "💻", "📁", "🌐", "💬", "✈", "📧", "🎮", "🎥", "📷", "🎤", "🎧", "🎵", "⏯", "⏮", "⏭", "⏹", "⏺", "🔊",
    "🔉", "🔇", "💡", "🔒", "🔓", "⏻", "💤", "⚙", "🔧", "📝", "📋", "✂", "🗑", "🔍", "⭐", "❤", "🔥", "❄", "🌙",
    "☀", "⌨", "🖱", "⬆", "⬇", "←", "→", "✔", "✖", "➕", "➖", "⏱", "📅", "🏠", "🚀", "🐱",
];

impl App {
    pub(super) fn inspector(&mut self, ui: &mut Ui) {
        let pages = self.page_names();
        let theme = self.effective().theme();
        let base = super::base_dir(&self.source);
        let has_clip = self.clipboard.is_some();
        let mut pick = None;
        let mut act = None;
        let selection = self.selection.clone();
        let here = self.preview.error.clone().filter(|p| self.problem_is_selected(p));
        let pad = match &selection {
            Some(Selection::Tiles(v)) if v.len() == 1 => self.pad_view(ui.ctx(), v[0], &theme, &base),
            _ => None,
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let Some(selection) = selection else {
                empty_state(ui);
                return;
            };
            let Some(page) = self.cfg.page.get_mut(&self.page) else { return };
            let mut env = Env { pages: &pages, theme: &theme, sensors: &self.sensors, base: &base, pick: &mut pick, pad };
            match selection {
                Selection::Tiles(v) if v.len() == 1 => {
                    let target = v[0];
                    let filled = edit::tile_get(page, target).is_some();
                    // Номера — как в конфиге (key.0 … key.14, side.0 … side.2).
                    let title = match target {
                        Target::Key(k) => format!("Кнопка {k}"),
                        Target::Side(t) => format!("Экранчик, плитка {t}"),
                    };
                    header(ui, &title, |ui| {
                        if theme::icon_button(ui, filled, icon::DELETE, "Очистить (Del)").clicked() {
                            act = Some(Act::Clear);
                        }
                        if theme::icon_button(ui, has_clip, icon::PASTE, "Вставить скопированную (Ctrl+V)").clicked() {
                            act = Some(Act::Paste);
                        }
                        if theme::icon_button(ui, filled, icon::COPY, "Копировать (Ctrl+C)").clicked() {
                            act = Some(Act::Copy);
                        }
                    });
                    problem(ui, here.as_ref());
                    let mut tile = edit::tile_get(page, target).cloned().unwrap_or_default();
                    let before = tile.clone();
                    tile_editor(ui, &mut tile, Id::unique(("tile", target)), matches!(target, Target::Key(_)), &mut env);
                    if tile != before {
                        edit::tile_set(page, target, tile);
                    }
                    card(ui, "Текст на несколько мест", |ui| {
                        theme::hint(ui, "Растяжка: крупное слово или котик ≽^•⩊•^≼ на несколько кнопок, части встают по местам. Ещё можно выбрать кнопки через Ctrl+клик и объединить.");
                        let r = ui.button(format!("{}  Сделать растяжкой отсюда", icon::MERGE));
                        if r.on_hover_text("У растяжки только текст и цвета: значок, картинка и виджет этой кнопки уйдут (Ctrl+Z вернёт)").clicked() {
                            act = Some(Act::Merge);
                        }
                    });
                }
                Selection::Tiles(v) => {
                    header(ui, &format!("Выбрано: {}", v.len()), |ui| {
                        if theme::icon_button(ui, true, icon::DELETE, "Очистить все (Del)").clicked() {
                            act = Some(Act::Clear);
                        }
                        if theme::icon_button(ui, has_clip, icon::PASTE, "Вставить скопированную во все (Ctrl+V)").clicked() {
                            act = Some(Act::Paste);
                        }
                    });
                    let mixed = v.iter().any(|t| matches!(t, Target::Side(_))) != v.iter().all(|t| matches!(t, Target::Side(_)));
                    let merge = ui.add_enabled(!mixed, egui::Button::new(format!("{}  Объединить в растяжку", icon::MERGE)).min_size(Vec2::new(ui.available_width(), 30.0)));
                    if merge.on_disabled_hover_text("Растяжка — либо на кнопках, либо на экранчике").clicked() {
                        act = Some(Act::Merge);
                    }
                    theme::hint(ui, "Цифры на панели — порядок частей текста в растяжке. Ctrl+клик — добавить или убрать место.");
                    ui.add_space(6.0);
                    let first = v[0];
                    theme::notice(
                        ui,
                        theme::TEXT_DIM,
                        icon::INFO,
                        &format!("Ниже — настройки первой выбранной ({first}). Что поменяешь — поменяется у всех выбранных, остальное у каждой останется своим."),
                    );
                    ui.add_space(6.0);
                    let before = edit::tile_get(page, first).cloned().unwrap_or_default();
                    let mut after = before.clone();
                    let pressable = v.iter().all(|t| matches!(t, Target::Key(_)));
                    tile_editor(ui, &mut after, Id::unique("tiles-multi"), pressable, &mut env);
                    if after != before {
                        for &t in &v {
                            let mut tile = edit::tile_get(page, t).cloned().unwrap_or_default();
                            edit::apply_diff(&before, &after, &mut tile);
                            edit::tile_set(page, t, tile);
                        }
                    }
                }
                Selection::Span(i) => {
                    let occupied: Vec<Target> = (0..SLOTS)
                        .map(Target::from_slot)
                        .filter(|&t| edit::tile_get(page, t).is_some() || edit::span_at(page, t).is_some_and(|s| s != i))
                        .collect();
                    let Some(span) = page.span.get_mut(i) else { return };
                    header(ui, "Растяжка", |ui| {
                        if theme::icon_button(ui, true, icon::DELETE, "Удалить растяжку (Del)").clicked() {
                            act = Some(Act::Clear);
                        }
                        if theme::icon_button(ui, true, icon::SPLIT, "Разбить на отдельные плитки").clicked() {
                            act = Some(Act::Split);
                        }
                    });
                    problem(ui, here.as_ref());
                    span_editor(ui, span, i, &occupied, &mut env);
                }
            }
        });
        if let Some(what) = pick {
            self.history.split();
            self.start_pick(what);
        }
        match act {
            Some(Act::Copy) => self.copy_selection(ui.ctx()),
            Some(Act::Paste) => self.paste_into_selection(None),
            Some(Act::Clear) => self.clear_selection(),
            Some(Act::Merge) => self.merge_selection(),
            Some(Act::Split) => self.split_selection(),
            None => {}
        }
    }

    /// Площадка для картинки выбранной плитки: её превью и исходник картинки.
    fn pad_view(&mut self, ctx: &egui::Context, target: Target, theme: &Theme, base: &Path) -> Option<PadView> {
        let rendered = self.preview.frame(&self.page, target.slot())?.0.id();
        let tile = self.cfg.page.get(&self.page).and_then(|p| edit::tile_get(p, target))?.clone();
        let [r, g, b] = tile.background.unwrap_or(theme.background).0.0;
        let source = tile.image.as_ref().and_then(|p| self.pad_source(ctx, &crate::config::resolve(base, p)));
        Some(PadView { rendered, source, background: Color32::from_rgb(r, g, b), settled: self.preview.settled() })
    }

    /// Исходник картинки текстурой (уменьшенный, первый кадр) — читается один раз на файл.
    fn pad_source(&mut self, ctx: &egui::Context, path: &Path) -> Option<(egui::TextureId, Vec2)> {
        if self.pad_source.as_ref().is_none_or(|(p, _)| p != path) {
            let tex = image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.decode().ok()).map(|img| {
                let img = img.thumbnail(512, 512).into_rgba8();
                let size = Vec2::new(img.width() as f32, img.height() as f32);
                let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                (ctx.load_texture("pad-source", ci, egui::TextureOptions::LINEAR), size)
            });
            self.pad_source = Some((path.to_path_buf(), tex));
        }
        self.pad_source.as_ref().and_then(|(_, t)| t.as_ref()).map(|(t, size)| (t.id(), *size))
    }

    fn problem_is_selected(&self, p: &Problem) -> bool {
        match (&p.place, &self.selection) {
            (Some(Place::Tile { page, target }), Some(Selection::Tiles(v))) => *page == self.page && v.contains(target),
            (Some(Place::Span { page, index }), Some(Selection::Span(i))) => *page == self.page && index == i,
            _ => false,
        }
    }
}

fn empty_state(ui: &mut Ui) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(icon::KEYS).size(40.0).color(theme::TEXT_FAINT));
        ui.label(RichText::new("Выбери кнопку на панели").color(theme::TEXT_DIM));
        theme::hint(ui, "Пустую тоже — так появляется новая.");
    });
}

/// Заголовок инспектора: название слева, кнопки-значки справа.
fn header(ui: &mut Ui, title: &str, buttons: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(egui::FontId::new(17.0, theme::semibold())).color(theme::TEXT_STRONG));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), buttons);
    });
    ui.add_space(6.0);
}

/// Ошибка конфига именно в выбранном — прямо над его настройками.
fn problem(ui: &mut Ui, p: Option<&Problem>) {
    if let Some(p) = p {
        theme::notice(ui, theme::ERR, icon::ALERT, &p.detail);
        ui.add_space(6.0);
    }
}

// ── Плитка ───────────────────────────────────────────────────────────────────

pub fn tile_editor(ui: &mut Ui, tc: &mut TileConfig, id: Id, pressable: bool, env: &mut Env) {
    card(ui, "Вид", |ui| {
        grid(ui, id.with("look"), |ui| {
            label(ui, "Значок");
            icon_field(ui, &mut tc.icon);
            ui.end_row();

            label(ui, "Картинка");
            image_field(ui, &mut tc.image, env.base, || *env.pick = Some(PickFor::Tile));
            ui.end_row();

            // Картинка есть у плитки или у её условий — тогда и размер, сдвиг, цвета.
            if tc.image.is_some() || tc.when.iter().any(|r| r.image.is_some()) {
                image_look(ui, tc, env.pad);
            }

            label(ui, if tc.image.is_some() || tc.icon.is_some() { "Подпись" } else { "Текст" });
            let hint = if tc.widget.is_some() { "{value} — значение виджета" } else { "текст на кнопке" };
            multiline(ui, &mut tc.text, hint);
            ui.end_row();

            label(ui, "Размер шрифта");
            size_field(ui, &mut tc.size);
            ui.end_row();

            label(ui, "Фон");
            color_field(ui, &mut tc.background, env.theme.background);
            ui.end_row();

            label(ui, "Цвет текста");
            color_field(ui, &mut tc.foreground, env.theme.foreground);
            ui.end_row();
        });
    });

    card(ui, "Виджет — живое значение", |ui| widget(ui, tc, id, env));

    if tc.widget.is_some() {
        card(ui, "Условия — вид от значения", |ui| rules(ui, tc, id, env));
    }

    if pressable {
        card(ui, "По нажатию", |ui| press_fields(ui, &mut tc.command, &mut tc.page, id, env));
    } else {
        theme::hint(ui, "Экранчик не нажимается — только показывает.");
    }
}

fn press_fields(ui: &mut Ui, command: &mut Option<String>, page: &mut Option<String>, id: Id, env: &Env) {
    grid(ui, id.with("press"), |ui| {
        label(ui, "Команда");
        ui.horizontal(|ui| {
            let width = ui.available_width() - 38.0;
            text_sized(ui, command, "например: ghostty", width);
            if theme::icon_button(ui, command.is_some(), icon::PLAY, "Запустить сейчас — проверить").clicked()
                && let Some(cmd) = command
            {
                super::run_detached(cmd);
            }
        });
        ui.end_row();
        label(ui, "Перейти на");
        page_field(ui, id.with("goto"), page, env.pages);
        ui.end_row();
    });
}

fn widget(ui: &mut Ui, tc: &mut TileConfig, id: Id, env: &mut Env) {
    let kinds = [
        (None, "нет"),
        (Some(WidgetKind::Clock), "часы"),
        (Some(WidgetKind::Cpu), "процессор"),
        (Some(WidgetKind::Ram), "память"),
        (Some(WidgetKind::Temp), "температура"),
        (Some(WidgetKind::Gpu), "видеокарта"),
        (Some(WidgetKind::Command), "вывод команды"),
    ];
    grid(ui, id.with("widget"), |ui| {
        label(ui, "Показывать");
        let before = tc.widget;
        let current = kinds.iter().find(|(k, _)| *k == tc.widget).map_or("нет", |(_, n)| n);
        egui::ComboBox::from_id_salt(id.with("kind")).selected_text(current).width(ui.available_width().min(200.0)).show_ui(ui, |ui| {
            for (k, name) in kinds {
                ui.selectable_value(&mut tc.widget, k, name);
            }
        });
        ui.end_row();
        if tc.widget != before {
            // Поля другого виджета мешали бы проверке конфига.
            tc.run = None;
            tc.format = None;
            tc.sensor = None;
            if tc.widget.is_none() {
                tc.interval = None;
                tc.bar = false;
                tc.max = None;
                tc.when.clear();
            }
        }

        match tc.widget {
            None => {}
            Some(WidgetKind::Clock) => {
                label(ui, "Формат");
                ui.vertical(|ui| {
                    text(ui, &mut tc.format, "%H:%M");
                    ui.horizontal_wrapped(|ui| {
                        for preset in ["%H:%M", "%H:%M:%S", "%a %d %b"] {
                            if ui.small_button(preset).clicked() {
                                tc.format = Some(preset.into());
                            }
                        }
                    });
                });
                ui.end_row();
            }
            Some(WidgetKind::Temp) => {
                label(ui, "Датчик");
                let current = tc.sensor.clone().unwrap_or_else(|| "процессор (сам найду)".into());
                egui::ComboBox::from_id_salt(id.with("sensor")).selected_text(current).width(ui.available_width().min(220.0)).show_ui(ui, |ui| {
                    ui.selectable_value(&mut tc.sensor, None, "процессор (сам найду)");
                    for s in env.sensors {
                        ui.selectable_value(&mut tc.sensor, Some(s.clone()), s);
                    }
                });
                ui.end_row();
            }
            Some(WidgetKind::Command) => {
                label(ui, "Команда");
                text(ui, &mut tc.run, "её вывод появится на плитке");
                ui.end_row();
            }
            Some(_) => {}
        }

        if tc.widget.is_some() {
            label(ui, "Обновлять");
            ui.horizontal_wrapped(|ui| {
                let mut custom = tc.interval.is_some();
                if ui.checkbox(&mut custom, "своё").changed() {
                    tc.interval = custom.then_some(2.0);
                }
                if let Some(v) = &mut tc.interval {
                    ui.add(egui::DragValue::new(v).range(0.2..=3600.0).speed(0.1).suffix(" с"));
                } else {
                    ui.label(RichText::new("как обычно").color(theme::TEXT_FAINT));
                }
            });
            ui.end_row();

            label(ui, "Полоса");
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut tc.bar, "показывать");
                if tc.bar {
                    let mut max = tc.max.unwrap_or(100.0);
                    ui.label(RichText::new("до").color(theme::TEXT_DIM));
                    if ui.add(egui::DragValue::new(&mut max).range(1.0..=100_000.0)).changed() {
                        tc.max = (max != 100.0).then_some(max);
                    }
                }
            });
            ui.end_row();
        }
    });
    if let Some(kind) = tc.widget {
        let vars = match kind {
            WidgetKind::Ram => "В тексте: {value} — проценты, {used} и {total} — гигабайты; {value:.1} — с одним знаком.",
            WidgetKind::Clock => "В тексте: {value} — время по формату.",
            WidgetKind::Command => "В тексте: {value} — вывод команды. Если он начинается с числа, работают условия «от–до» и полоса.",
            _ => "В тексте: {value}; {value:.1} — с одним знаком после запятой.",
        };
        theme::hint(ui, vars);
    }
}

fn rules(ui: &mut Ui, tc: &mut TileConfig, id: Id, env: &mut Env) {
    theme::hint(ui, "Проверяются сверху вниз; первое подошедшее меняет вид плитки.");
    let is_clock = tc.widget == Some(WidgetKind::Clock);
    let mut action = None;
    let count = tc.when.len();
    for (i, rule) in tc.when.iter_mut().enumerate() {
        let rid = id.with(("rule", i));
        egui::Frame::NONE
            .fill(theme::SURFACE_2)
            .stroke(egui::Stroke::new(1.0, theme::BORDER))
            .corner_radius(theme::R_WIDGET)
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Условие {}", i + 1)).color(theme::TEXT_STRONG));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(icon::DELETE).on_hover_text("Удалить").clicked() {
                            action = Some(RuleAction::Remove(i));
                        }
                        if i + 1 < count && ui.small_button(icon::DOWN).on_hover_text("Ниже").clicked() {
                            action = Some(RuleAction::Swap(i, i + 1));
                        }
                        if i > 0 && ui.small_button(icon::UP).on_hover_text("Выше").clicked() {
                            action = Some(RuleAction::Swap(i - 1, i));
                        }
                    });
                });
                rule_editor(ui, rule, rid, is_clock, env, i);
            });
    }
    if let Some(a) = action {
        match a {
            RuleAction::Remove(i) => {
                tc.when.remove(i);
            }
            RuleAction::Swap(a, b) => tc.when.swap(a, b),
        }
    }
    if ui.button(format!("{} Условие", icon::PLUS)).clicked() {
        tc.when.push(RuleConfig { from: Some(Threshold { value: 50.0, is_time: is_clock }), ..Default::default() });
    }
}

enum RuleAction {
    Remove(usize),
    Swap(usize, usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Range,
    Equals,
    Always,
}

fn rule_editor(ui: &mut Ui, rule: &mut RuleConfig, id: Id, is_clock: bool, env: &mut Env, index: usize) {
    let mode = if rule.equals.is_some() {
        Mode::Equals
    } else if rule.from.is_some() || rule.to.is_some() {
        Mode::Range
    } else {
        Mode::Always
    };
    grid(ui, id.with("cond"), |ui| {
        label(ui, "Когда");
        let mut new_mode = mode;
        let name = |m: Mode| match m {
            Mode::Range => "значение от – до",
            Mode::Equals => "значение равно",
            Mode::Always => "всегда",
        };
        egui::ComboBox::from_id_salt(id.with("mode")).selected_text(name(mode)).width(ui.available_width().min(200.0)).show_ui(ui, |ui| {
            for m in [Mode::Range, Mode::Equals, Mode::Always] {
                ui.selectable_value(&mut new_mode, m, name(m));
            }
        });
        ui.end_row();
        if new_mode != mode {
            rule.from = None;
            rule.to = None;
            rule.equals = None;
            match new_mode {
                Mode::Range => rule.from = Some(Threshold { value: if is_clock { 600.0 } else { 50.0 }, is_time: is_clock }),
                Mode::Equals => rule.equals = Some(Literal(String::new())),
                Mode::Always => {}
            }
        }
        match new_mode {
            Mode::Range => {
                let hint = if is_clock { "ЧЧ:ММ" } else { "число" };
                label(ui, "От (включая)");
                threshold_field(ui, id.with("from"), &mut rule.from, hint);
                ui.end_row();
                label(ui, "До");
                threshold_field(ui, id.with("to"), &mut rule.to, hint);
                ui.end_row();
            }
            Mode::Equals => {
                label(ui, "Равно");
                let mut s = rule.equals.as_ref().map(|l| l.0.clone()).unwrap_or_default();
                if ui.add(TextEdit::singleline(&mut s).hint_text("Playing").desired_width(f32::INFINITY)).changed() {
                    rule.equals = Some(Literal(s));
                }
                ui.end_row();
            }
            Mode::Always => {}
        }

        label(ui, "Значок");
        icon_field(ui, &mut rule.icon);
        ui.end_row();
        label(ui, "Картинка");
        image_field(ui, &mut rule.image, env.base, || *env.pick = Some(PickFor::Rule(index)));
        ui.end_row();
        label(ui, "Текст");
        multiline(ui, &mut rule.text, "как у плитки");
        ui.end_row();
        label(ui, "Фон");
        color_field(ui, &mut rule.background, env.theme.background);
        ui.end_row();
        label(ui, "Цвет текста");
        color_field(ui, &mut rule.foreground, env.theme.foreground);
        ui.end_row();
    });
    if is_clock && mode == Mode::Range {
        theme::hint(ui, "Если «от» позже «до» — диапазон через полночь (22:00 → 06:00).");
    }
}

// ── Растяжка ─────────────────────────────────────────────────────────────────

fn span_editor(ui: &mut Ui, span: &mut SpanConfig, index: usize, occupied: &[Target], env: &mut Env) {
    let id = Id::unique(("span", index));
    card(ui, "Места", |ui| {
        places_map(ui, id.with("map"), span, occupied);
        theme::hint(ui, "Нажимай на клетки, чтобы добавить место или убрать. Цифры — порядок частей текста, перечёркнутые клетки заняты другими плитками.");
    });

    card(ui, "Текст", |ui| {
        frames_editor(ui, span);
        ui.add_space(4.0);
        grid(ui, id.with("look"), |ui| {
            label(ui, "Размер шрифта");
            size_field(ui, &mut span.size);
            ui.end_row();

            label(ui, "Фон");
            color_field(ui, &mut span.background, env.theme.background);
            ui.end_row();

            label(ui, "Цвет текста");
            color_field(ui, &mut span.foreground, env.theme.foreground);
            ui.end_row();
        });
    });

    if span.side.is_empty() {
        card(ui, "По нажатию на любую из кнопок", |ui| press_fields(ui, &mut span.command, &mut span.page, id, env));
    } else {
        theme::hint(ui, "Экранчик не нажимается — только показывает.");
    }
}

/// Мини-панель: клик по клетке добавляет место в растяжку или убирает его.
fn places_map(ui: &mut Ui, id: Id, span: &mut SpanConfig, occupied: &[Target]) {
    const CELL: f32 = 30.0;
    const GAP: f32 = 4.0;
    let cols = f32::from(COLS);
    let size = Vec2::new(cols * CELL + (cols - 1.0) * GAP + 12.0 + CELL, 3.0 * CELL + 2.0 * GAP);
    let (area, _) = ui.allocate_exact_size(size, Sense::hover());
    let targets = span.targets();
    let side_span = !span.side.is_empty();
    let mut toggle = None;
    for slot in 0..SLOTS {
        let t = Target::from_slot(slot);
        let min = match t {
            Target::Key(k) => area.min + Vec2::new(f32::from(k % COLS) * (CELL + GAP), f32::from(k / COLS) * (CELL + GAP)),
            Target::Side(s) => area.min + Vec2::new(cols * (CELL + GAP) + 12.0 - GAP, f32::from(s) * (CELL + GAP)),
        };
        let rect = egui::Rect::from_min_size(min, Vec2::splat(CELL));
        let order = targets.iter().position(|&x| x == t);
        let other_kind = side_span != matches!(t, Target::Side(_));
        let taken = occupied.contains(&t);
        let resp = ui.interact(rect, id.with(slot), Sense::click());
        let p = ui.painter();
        let round = CornerRadius::same(5);
        let (tip, clickable) = match order {
            Some(_) if targets.len() == 1 => ("Последнее место — растяжку целиком удаляет корзина вверху", false),
            Some(_) => ("Убрать из растяжки", true),
            None if taken => ("Занято другой плиткой — сначала очисти её", false),
            None if other_kind => ("Растяжка — либо на кнопках, либо на экранчике", false),
            None => ("Добавить в растяжку", true),
        };
        match order {
            Some(n) => {
                p.rect_filled(rect, round, theme::TEXT_STRONG);
                p.text(rect.center(), egui::Align2::CENTER_CENTER, (n + 1).to_string(), egui::FontId::new(13.0, theme::semibold()), theme::BG);
            }
            None if taken => {
                // Перечёркнуто: место занято другой плиткой.
                p.rect_filled(rect, round, theme::SURFACE_2);
                let r = rect.shrink(8.0);
                p.line_segment([r.left_top(), r.right_bottom()], egui::Stroke::new(1.0, theme::TEXT_FAINT));
            }
            None if other_kind => {
                p.rect_filled(rect, round, theme::SURFACE);
            }
            None => {
                let fill = if resp.hovered() { theme::SURFACE_3 } else { theme::SURFACE_2 };
                p.rect(rect, round, fill, egui::Stroke::new(1.0, theme::BORDER_STRONG), egui::StrokeKind::Inside);
            }
        }
        let resp = resp.on_hover_text(tip);
        if clickable {
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                toggle = Some(t);
            }
        }
    }
    if let Some(t) = toggle {
        edit::toggle_span_place(span, t);
    }
}

/// Кадры по строкам: текст и задержка у каждого. Счётчик частей сразу показывает,
/// сходится ли текст с местами.
fn frames_editor(ui: &mut Ui, span: &mut SpanConfig) {
    let places = span.targets().len();
    let mut frames = edit::frames(span);
    let count = frames.len();
    let mut changed = false;
    let mut remove = None;
    for (i, (text, delay)) in frames.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            if count > 1 {
                ui.label(RichText::new(format!("{}", i + 1)).color(theme::TEXT_FAINT));
            }
            let tail = if count > 1 { 160.0 } else { 52.0 };
            let edit = TextEdit::singleline(text).hint_text("части через пробел").desired_width((ui.available_width() - tail).max(80.0));
            changed |= ui.add(edit).changed();
            let parts = text.split_whitespace().count();
            let (color, tip) = if parts == places {
                (theme::OK, "частей столько же, сколько мест".to_string())
            } else {
                (theme::ERR, format!("частей {parts}, а мест {places} — должно совпадать"))
            };
            ui.label(RichText::new(format!("{parts}/{places}")).size(12.5).color(color)).on_hover_text(tip);
            if count > 1 {
                changed |= ui.add(egui::DragValue::new(delay).range(0.02..=60.0).speed(0.01).max_decimals(2).suffix(" с")).on_hover_text("Сколько показывать кадр").changed();
                if ui.small_button(icon::CLOSE).on_hover_text("Убрать кадр").clicked() {
                    remove = Some(i);
                }
            }
        });
    }
    if let Some(i) = remove {
        frames.remove(i);
        changed = true;
    }
    ui.horizontal(|ui| {
        if ui.button(format!("{} Кадр", icon::PLUS)).on_hover_text("Несколько кадров — анимация (например, котик моргает)").clicked() {
            let last = frames.last().cloned().unwrap_or_default();
            frames.push(last);
            changed = true;
        }
        theme::hint(ui, "Части через пробел встают по местам по порядку, шрифт у всех общий.");
    });
    if changed {
        edit::set_span_frames(span, frames);
    }
}

// ── Поля ─────────────────────────────────────────────────────────────────────

/// Карточка с заголовком.
pub fn card(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    theme::card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        theme::section(ui, title);
        add(ui);
    });
    ui.add_space(8.0);
}

pub fn grid(ui: &mut Ui, id: Id, add: impl FnOnce(&mut Ui)) {
    // Без потолка поле «во всю ширину» во второй колонке получает ширину всей сетки
    // и выталкивает строку за край панели на ширину колонки подписей.
    let max = (ui.available_width() - 84.0 - 10.0).max(120.0);
    egui::Grid::new(id).num_columns(2).spacing([10.0, 8.0]).min_col_width(84.0).max_col_width(max).show(ui, add);
}

pub fn label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(theme::TEXT_DIM));
}

pub fn text(ui: &mut Ui, value: &mut Option<String>, hint: &str) {
    text_sized(ui, value, hint, f32::INFINITY);
}

fn text_sized(ui: &mut Ui, value: &mut Option<String>, hint: &str, width: f32) {
    let mut s = value.clone().unwrap_or_default();
    if ui.add(TextEdit::singleline(&mut s).hint_text(hint).desired_width(width)).changed() {
        *value = (!s.is_empty()).then_some(s);
    }
}

fn multiline(ui: &mut Ui, value: &mut Option<String>, hint: &str) {
    let mut s = value.clone().unwrap_or_default();
    if ui.add(TextEdit::multiline(&mut s).hint_text(hint).desired_rows(1).desired_width(f32::INFINITY)).changed() {
        *value = (!s.is_empty()).then_some(s);
    }
}

fn icon_field(ui: &mut Ui, value: &mut Option<String>) {
    ui.horizontal_wrapped(|ui| {
        text_sized(ui, value, "эмодзи", 64.0);
        ui.menu_button(icon::PALETTE_SMALL, |ui| {
            ui.set_max_width(330.0);
            ui.horizontal_wrapped(|ui| {
                for &ic in ICONS {
                    if ui.add(egui::Button::new(RichText::new(ic).size(18.0)).min_size(egui::vec2(32.0, 32.0))).clicked() {
                        *value = Some(ic.to_string());
                        ui.close();
                    }
                }
            });
        })
        .response
        .on_hover_text("Выбрать значок");
        if value.is_some() && ui.small_button(icon::CLOSE).on_hover_text("Убрать").clicked() {
            *value = None;
        }
    });
}

/// Кнопки — первыми, имя файла — после них и с многоточием: длинное имя
/// не выталкивает кнопки за край. Полный путь — в подсказке.
fn image_field(ui: &mut Ui, value: &mut Option<std::path::PathBuf>, base: &Path, pick: impl FnOnce()) {
    ui.horizontal(|ui| {
        if ui.button(format!("{} Обзор", icon::FOLDER)).clicked() {
            pick();
        }
        if value.is_some() && ui.small_button(icon::CLOSE).on_hover_text("Убрать").clicked() {
            *value = None;
        }
        match value {
            Some(p) => {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let missing = !crate::config::resolve(base, p).exists();
                let color = if missing { theme::ERR } else { theme::TEXT_STRONG };
                let r = ui.add(egui::Label::new(RichText::new(name).color(color)).truncate());
                if missing {
                    r.on_hover_text(format!("{}\nфайл не найден — плитка будет без картинки", p.display()));
                } else {
                    r.on_hover_text(p.display().to_string());
                }
            }
            None => {
                ui.label(RichText::new("нет").color(theme::TEXT_FAINT));
            }
        }
    });
}

/// Размер, сдвиг и цвета картинки (строки сетки «Вид»). С превью плитки — ещё и
/// площадка: тянешь — картинка двигается, колесо — масштаб, двойной клик — как было.
fn image_look(ui: &mut Ui, tc: &mut TileConfig, pad: Option<PadView>) {
    label(ui, "Размер");
    ui.horizontal(|ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 70.0).clamp(80.0, 180.0);
        let mut zoom = tc.zoom.unwrap_or(1.0);
        let slider = egui::Slider::new(&mut zoom, 0.2..=4.0).logarithmic(true).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)).custom_parser(|s| {
            s.trim().trim_end_matches('%').trim().replace(',', ".").parse::<f64>().ok().map(|v| v / 100.0)
        });
        if ui.add(slider).on_hover_text("100% — заполнить плитку; меньше — видно всю картинку, по краям фон").changed() {
            tc.zoom = ((zoom - 1.0).abs() > 0.001).then_some(zoom.clamp(0.05, MAX_ZOOM));
        }
    });
    ui.end_row();

    label(ui, "Сдвиг");
    ui.horizontal(|ui| {
        let mut off = tc.offset.unwrap_or([0.0, 0.0]);
        let x = ui.add(egui::DragValue::new(&mut off[0]).range(-200.0..=200.0).speed(0.5).fixed_decimals(0).prefix("→ ").suffix(" px"));
        let y = ui.add(egui::DragValue::new(&mut off[1]).range(-200.0..=200.0).speed(0.5).fixed_decimals(0).prefix("↓ ").suffix(" px"));
        if x.changed() || y.changed() {
            tc.offset = (off != [0.0, 0.0]).then_some(off);
        }
        if (tc.zoom.is_some() || tc.offset.is_some()) && ui.small_button(icon::UNDO).on_hover_text("Как было: 100%, без сдвига").clicked() {
            tc.zoom = None;
            tc.offset = None;
        }
    });
    ui.end_row();

    if let Some(pad) = pad {
        label(ui, "Положение");
        placement_pad(ui, tc, pad);
        ui.end_row();
    }

    label(ui, "Цвета");
    ui.vertical(|ui| {
        let mut on = tc.recolor.is_some();
        let tip = "Перекрасить картинку в цвета плитки — чтобы всё было в одном стиле";
        if ui.checkbox(&mut on, "в цветах темы").on_hover_text(tip).changed() {
            tc.recolor = on.then_some(Recolor::Auto);
        }
        if let Some(mode) = &mut tc.recolor {
            ui.horizontal(|ui| {
                for (m, name, tip) in [
                    (Recolor::Auto, "авто", "значок (с прозрачностью) — силуэтом, фото — тонами"),
                    (Recolor::Tint, "силуэт", "вся картинка цветом текста, прозрачность сохраняется"),
                    (Recolor::Duotone, "тона", "тёмное — цветом фона, светлое — цветом текста"),
                ] {
                    ui.selectable_value(mode, m, name).on_hover_text(tip);
                }
            });
        }
    });
    ui.end_row();
}

/// Площадка с превью плитки: перетаскивание двигает картинку, колесо меняет размер.
fn placement_pad(ui: &mut Ui, tc: &mut TileConfig, pad: PadView) {
    const SIDE: f32 = 128.0;
    let tile = crate::panel::KEY_IMAGE_SIZE as f32;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(SIDE), Sense::click_and_drag());
    // Сначала правка — чтобы картинка ниже нарисовалась уже на новом месте.
    if resp.dragged() {
        let d = resp.drag_delta() * (tile / SIDE);
        let mut off = tc.offset.unwrap_or([0.0, 0.0]);
        off[0] = (off[0] + d.x).clamp(-200.0, 200.0);
        off[1] = (off[1] + d.y).clamp(-200.0, 200.0);
        tc.offset = Some(off).filter(|o| *o != [0.0, 0.0]);
    }
    if resp.drag_stopped()
        && let Some(o) = &mut tc.offset
    {
        *o = [o[0].round(), o[1].round()];
    }
    if resp.hovered() {
        // Колесо забираем себе — иначе заодно прокрутится вся панель настроек.
        let scroll = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
        if scroll != 0.0 {
            let zoom = (tc.zoom.unwrap_or(1.0) * (scroll * 0.0012).exp()).clamp(0.2, 4.0);
            tc.zoom = ((zoom - 1.0).abs() > 0.005).then_some(zoom);
        }
    }
    if resp.double_clicked() {
        tc.zoom = None;
        tc.offset = None;
    }

    let painter = ui.painter_at(rect);
    let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    match pad.source.filter(|_| resp.dragged() || !pad.settled) {
        // Превью ещё не догнало — рисуем исходник сами, по тем же формулам, что и демон.
        Some((tex, dims)) => {
            painter.rect_filled(rect, 6, pad.background);
            let zoom = tc.zoom.unwrap_or(1.0);
            let off = tc.offset.unwrap_or([0.0, 0.0]);
            let size = dims * (tile / dims.x.min(dims.y).max(1.0) * zoom);
            let min = Vec2::new((tile - size.x) / 2.0 + off[0], (tile - size.y) / 2.0 + off[1]);
            let k = SIDE / tile;
            painter.image(tex, egui::Rect::from_min_size(rect.min + min * k, size * k), full, Color32::WHITE);
        }
        None => {
            painter.image(pad.rendered, rect, full, Color32::WHITE);
        }
    }
    let active = resp.hovered() || resp.dragged();
    let p = ui.painter();
    p.rect_stroke(rect, 6, egui::Stroke::new(1.0, if active { theme::TEXT_DIM } else { theme::BORDER_STRONG }), egui::StrokeKind::Outside);
    if active {
        let c = rect.center();
        let line = egui::Stroke::new(1.0, Color32::from_white_alpha(60));
        p.line_segment([egui::pos2(c.x, rect.top()), egui::pos2(c.x, rect.bottom())], line);
        p.line_segment([egui::pos2(rect.left(), c.y), egui::pos2(rect.right(), c.y)], line);
    }
    resp.on_hover_text("Тяни — сдвинуть, колесо — размер, двойной клик — как было").on_hover_cursor(egui::CursorIcon::Grab);
}

fn size_field(ui: &mut Ui, value: &mut Option<f32>) {
    ui.horizontal_wrapped(|ui| {
        let mut auto = value.is_none();
        if ui.checkbox(&mut auto, "подобрать").changed() {
            *value = (!auto).then_some(18.0);
        }
        if let Some(v) = value {
            ui.add(egui::DragValue::new(v).range(6.0..=80.0).speed(0.3).suffix(" px"));
        }
    });
}

fn color_field(ui: &mut Ui, value: &mut Option<Color>, theme_color: Color) {
    ui.horizontal_wrapped(|ui| {
        let mut own = value.is_some();
        if ui.checkbox(&mut own, "свой").changed() {
            *value = own.then_some(value.unwrap_or(theme_color));
        }
        match value {
            Some(c) => {
                color_edit(ui, c);
            }
            None => {
                swatch(ui, theme_color, 18.0);
                ui.label(RichText::new("как в теме").color(theme::TEXT_FAINT));
            }
        }
    });
}

/// Кнопка-образец цвета; по клику — палитра, поле `#rrggbb` и «Вставить».
/// (Палитра egui умеет только копировать, а вставить цвет было некуда.)
pub fn color_edit(ui: &mut Ui, c: &mut Color) -> bool {
    let popup_id = ui.auto_id_with("color-popup");
    let [r, g, b] = c.0.0;
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(36.0, ui.spacing().interact_size.y - 4.0), Sense::click());
    let stroke = if open || resp.hovered() { theme::TEXT_DIM } else { theme::BORDER_STRONG };
    ui.painter().rect(rect, 4, Color32::from_rgb(r, g, b), egui::Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    let resp = resp.on_hover_text(String::from(*c)).on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut changed = false;
    egui::Popup::menu(&resp).id(popup_id).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.spacing_mut().slider_width = 240.0;
        let mut c32 = Color32::from_rgb(r, g, b);
        if egui::color_picker::color_picker_color32(ui, &mut c32, egui::color_picker::Alpha::Opaque) {
            *c = Color(Rgb([c32.r(), c32.g(), c32.b()]));
            changed = true;
        }
        ui.add_space(4.0);
        let bad_id = popup_id.with("bad");
        let mut hex_focused = false;
        ui.horizontal(|ui| {
            label(ui, "Цвет");
            let hex_id = popup_id.with("hex");
            let shown = String::from(*c);
            draft_field(ui, hex_id, shown, "#rrggbb", 90.0, |s| match parse_color(s) {
                Some(new) => {
                    *c = new;
                    changed = true;
                    true
                }
                None => false,
            });
            hex_focused = ui.memory(|m| m.focused().is_some());
            if ui.button(format!("{}  Вставить", icon::PASTE)).on_hover_text("Из буфера обмена: #rrggbb, #rgb или «r, g, b»").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
        });
        // Вставка без поля ввода: кнопка «Вставить» или Ctrl+V прямо в палитре.
        let pasted = ui.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Paste(t) => Some(t.clone()),
                _ => None,
            })
        });
        if let Some(text) = pasted.filter(|_| !hex_focused) {
            match parse_color(&text) {
                Some(new) => {
                    *c = new;
                    changed = true;
                    ui.data_mut(|d| d.remove::<bool>(bad_id));
                }
                None => {
                    ui.data_mut(|d| d.insert_temp(bad_id, true));
                }
            }
        }
        if ui.data(|d| d.get_temp::<bool>(bad_id)).unwrap_or(false) {
            ui.label(RichText::new("В буфере обмена не цвет").size(12.0).color(theme::ERR));
        }
    });
    changed
}

/// Цвет из буфера обмена: `#89b4fa`, `#fff`, `89b4fa` или `137, 180, 250` (так копирует палитра).
fn parse_color(text: &str) -> Option<Color> {
    let t = text.trim();
    if let Ok(c) = Color::try_from(t.to_string()) {
        return Some(c);
    }
    let inner = t.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')).unwrap_or(t);
    let parts: Vec<u8> = inner.split(|ch: char| ch == ',' || ch.is_whitespace()).filter(|p| !p.is_empty()).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    match parts.as_slice() {
        [r, g, b] => Some(Color(Rgb([*r, *g, *b]))),
        _ => None,
    }
}

/// Образец цвета с рамкой — тёмный цвет на тёмном фоне иначе не видно.
pub fn swatch(ui: &mut Ui, c: Color, side: f32) {
    let [r, g, b] = c.0.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), Sense::hover());
    ui.painter().rect(rect, 4, Color32::from_rgb(r, g, b), egui::Stroke::new(1.0, theme::BORDER_STRONG), egui::StrokeKind::Inside);
}

fn page_field(ui: &mut Ui, id: Id, value: &mut Option<String>, pages: &[String]) {
    let current = value.clone().unwrap_or_else(|| "—".into());
    egui::ComboBox::from_id_salt(id).selected_text(current).width(ui.available_width().min(200.0)).show_ui(ui, |ui| {
        ui.selectable_value(value, None, "—");
        for p in pages {
            ui.selectable_value(value, Some(p.clone()), p);
        }
    });
}

/// Поле с черновиком: пока человек печатает, неверный ввод не портит значение,
/// а подсвечивается красным.
fn draft_field(ui: &mut Ui, id: Id, shown: String, hint: &str, width: f32, apply: impl FnOnce(&str) -> bool) {
    let mut buf = ui.data(|d| d.get_temp::<String>(id)).unwrap_or(shown);
    let r = ui.add(TextEdit::singleline(&mut buf).hint_text(hint).desired_width(width));
    // Узнаём всё про поле до `data_mut`: внутри него контекст egui заблокирован,
    // и `has_focus()` там ждал бы сам себя.
    let (changed, focused) = (r.changed(), r.has_focus());
    let ok = !changed || apply(&buf);
    let bad = id.with("bad");
    let invalid = ui.data_mut(|d| {
        if focused {
            d.insert_temp(id, buf);
        } else {
            d.remove::<String>(id);
        }
        let flag = d.get_temp_mut_or_default::<bool>(bad);
        if changed {
            *flag = !ok;
        }
        if !focused {
            *flag = false;
        }
        *flag
    });
    if invalid {
        ui.painter().rect_stroke(r.rect, 4, egui::Stroke::new(1.5, theme::ERR), egui::StrokeKind::Outside);
    }
}

fn threshold_field(ui: &mut Ui, id: Id, value: &mut Option<Threshold>, hint: &str) {
    let shown = value.map(|t| t.display()).unwrap_or_default();
    draft_field(ui, id, shown, hint, 90.0, |s| {
        if s.trim().is_empty() {
            *value = None;
            return true;
        }
        match Threshold::parse(s) {
            Ok(t) => {
                *value = Some(t);
                true
            }
            Err(_) => false,
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_paste_in_any_usual_form() {
        let c = |r, g, b| Some(Color(Rgb([r, g, b])));
        assert_eq!(parse_color(" #89b4fa\n"), c(0x89, 0xb4, 0xfa));
        assert_eq!(parse_color("fff"), c(255, 255, 255));
        assert_eq!(parse_color("137, 180, 250"), c(137, 180, 250));
        assert_eq!(parse_color("rgb(1,2,3)"), c(1, 2, 3));
        assert_eq!(parse_color("котик"), None);
        assert_eq!(parse_color("1, 2"), None);
    }
}
