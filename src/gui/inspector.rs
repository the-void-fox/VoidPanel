//! Правая панель: настройки выбранной плитки или растяжки.

use eframe::egui::{self, Color32, Id, RichText, TextEdit, Ui};
use image::Rgb;

use super::theme::{self, icon};
use crate::{
    config::{Color, Literal, OneOrMany, RuleConfig, SpanConfig, Theme, Threshold, TileConfig, WidgetKind},
    panel::Target,
};

/// Что попросили выбрать в системном диалоге файла.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickImage {
    Tile,
    Rule(usize),
}

/// Общее для всех полей: список страниц (для «перейти на…»), тема (цвета по умолчанию),
/// датчики температуры и запрос на выбор картинки, который выполнит приложение.
pub struct Env<'a> {
    pub pages: &'a [String],
    pub theme: &'a Theme,
    pub sensors: &'a [String],
    pub pick: &'a mut Option<PickImage>,
}

/// Значки для быстрого выбора: то, что чаще всего нужно на стрим-панели.
const ICONS: &[&str] = &[
    "🖥", "💻", "📁", "🌐", "💬", "✈", "📧", "🎮", "🎥", "📷", "🎤", "🎧", "🎵", "⏯", "⏮", "⏭", "⏹", "⏺", "🔊",
    "🔉", "🔇", "💡", "🔒", "🔓", "⏻", "💤", "⚙", "🔧", "📝", "📋", "✂", "🗑", "🔍", "⭐", "❤", "🔥", "❄", "🌙",
    "☀", "⌨", "🖱", "⬆", "⬇", "←", "→", "✔", "✖", "➕", "➖", "⏱", "📅", "🏠", "🚀", "🐱",
];

// ── Плитка ───────────────────────────────────────────────────────────────────

pub fn tile(ui: &mut Ui, tc: &mut TileConfig, target: Target, env: &mut Env) {
    let id = Id::unique(("tile", target));

    card(ui, "Вид", |ui| {
        grid(ui, id.with("look"), |ui| {
            label(ui, "Значок");
            icon_field(ui, &mut tc.icon);
            ui.end_row();

            label(ui, "Картинка");
            image_field(ui, &mut tc.image, || *env.pick = Some(PickImage::Tile));
            ui.end_row();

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

    match target {
        Target::Key(_) => card(ui, "По нажатию", |ui| {
            grid(ui, id.with("press"), |ui| {
                label(ui, "Команда");
                text(ui, &mut tc.command, "например: ghostty");
                ui.end_row();
                label(ui, "Перейти на");
                page_field(ui, id.with("goto"), &mut tc.page, env.pages);
                ui.end_row();
            });
        }),
        Target::Side(_) => theme::hint(ui, "Экранчик не нажимается — только показывает."),
    }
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
        image_field(ui, &mut rule.image, || *env.pick = Some(PickImage::Rule(index)));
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

pub fn span(ui: &mut Ui, span: &mut SpanConfig, index: usize, env: &mut Env) {
    let id = Id::unique(("span", index));
    card(ui, "Растяжка — текст на несколько мест", |ui| {
        theme::hint(ui, "Каждая строка — кадр анимации. Части кадра через пробел встают по местам по порядку, шрифт у всех общий.");
        grid(ui, id.with("main"), |ui| {
            label(ui, "Где");
            ui.horizontal_wrapped(|ui| {
                let mut on_side = !span.side.is_empty();
                let before = on_side;
                ui.selectable_value(&mut on_side, false, "кнопки");
                ui.selectable_value(&mut on_side, true, "экранчик");
                if on_side != before {
                    if on_side {
                        span.side = std::mem::take(&mut span.keys).into_iter().filter(|&k| k < 3).collect();
                        span.command = None;
                        span.page = None;
                    } else {
                        span.keys = std::mem::take(&mut span.side);
                    }
                }
            });
            ui.end_row();

            label(ui, "Номера мест");
            let list = if span.side.is_empty() { &mut span.keys } else { &mut span.side };
            ui.vertical(|ui| {
                numbers_field(ui, id.with("places"), list);
                theme::hint(ui, "через пробел; кнопки 0–14 по строкам слева направо, экранчик 0–2 сверху вниз");
            });
            ui.end_row();

            label(ui, "Кадры");
            let mut frames = span.text.to_vec().join("\n");
            if ui.add(TextEdit::multiline(&mut frames).desired_rows(2).desired_width(f32::INFINITY)).changed() {
                let lines: Vec<String> = frames.lines().map(String::from).collect();
                span.text = if lines.len() <= 1 { OneOrMany::One(lines.into_iter().next().unwrap_or_default()) } else { OneOrMany::Many(lines) };
            }
            ui.end_row();

            label(ui, "Задержки, с");
            delays_field(ui, id.with("delays"), &mut span.delays);
            ui.end_row();

            label(ui, "Размер шрифта");
            size_field(ui, &mut span.size);
            ui.end_row();

            label(ui, "Фон");
            color_field(ui, &mut span.background, env.theme.background);
            ui.end_row();

            label(ui, "Цвет текста");
            color_field(ui, &mut span.foreground, env.theme.foreground);
            ui.end_row();

            if span.side.is_empty() {
                label(ui, "Команда");
                text(ui, &mut span.command, "по нажатию на любую из кнопок");
                ui.end_row();
                label(ui, "Перейти на");
                page_field(ui, id.with("goto"), &mut span.page, env.pages);
                ui.end_row();
            }
        });
    });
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
        });
        if value.is_some() && ui.small_button(icon::CLOSE).on_hover_text("Убрать").clicked() {
            *value = None;
        }
    });
}

fn image_field(ui: &mut Ui, value: &mut Option<std::path::PathBuf>, pick: impl FnOnce()) {
    ui.horizontal_wrapped(|ui| {
        match value {
            Some(p) => {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                ui.label(RichText::new(name).color(theme::TEXT_STRONG)).on_hover_text(p.display().to_string());
            }
            None => {
                ui.label(RichText::new("нет").color(theme::TEXT_FAINT));
            }
        }
        if ui.button(format!("{} Обзор", icon::FOLDER)).clicked() {
            pick();
        }
        if value.is_some() && ui.small_button(icon::CLOSE).on_hover_text("Убрать").clicked() {
            *value = None;
        }
    });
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
                let mut rgb = c.0.0;
                if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                    *c = Color(Rgb(rgb));
                }
            }
            None => {
                let [r, g, b] = theme_color.0.0;
                let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 4, Color32::from_rgb(r, g, b));
                ui.label(RichText::new("как в теме").color(theme::TEXT_FAINT));
            }
        }
    });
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

fn numbers_field(ui: &mut Ui, id: Id, list: &mut Vec<u8>) {
    let shown = list.iter().map(u8::to_string).collect::<Vec<_>>().join(" ");
    draft_field(ui, id, shown, "5 6 7", 120.0, |s| {
        match s.split_whitespace().map(str::parse::<u8>).collect::<Result<Vec<_>, _>>() {
            Ok(v) if !v.is_empty() => {
                *list = v;
                true
            }
            _ => false,
        }
    });
}

fn delays_field(ui: &mut Ui, id: Id, value: &mut Option<OneOrMany<f64>>) {
    let shown = match value {
        None => String::new(),
        Some(d) => d.to_vec().iter().map(f64::to_string).collect::<Vec<_>>().join(" "),
    };
    draft_field(ui, id, shown, "0.5 на кадр", 140.0, |s| {
        if s.trim().is_empty() {
            *value = None;
            return true;
        }
        match s.split_whitespace().map(|x| x.replace(',', ".").parse::<f64>()).collect::<Result<Vec<_>, _>>() {
            Ok(v) if v.len() == 1 => {
                *value = Some(OneOrMany::One(v[0]));
                true
            }
            Ok(v) if !v.is_empty() => {
                *value = Some(OneOrMany::Many(v));
                true
            }
            _ => false,
        }
    });
}
