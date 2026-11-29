//! Тема «Void» — как в VoidConnect: монохром, почти чёрный фон, белые и серые акценты;
//! цвет только у смысла (статусы, ошибки).
//!
//! Шрифты: Inter для текста, FiraCode Nerd Font для значков. Здесь же общие элементы:
//! заголовок страницы, карточка, главная кнопка, пункт бокового меню, плашки.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Margin, RichText,
    Stroke, TextStyle, Vec2, epaint::Shadow, style::TextCursorStyle,
};

// ── Палитра ──────────────────────────────────────────────────────────────────

/// Фон центральной области.
pub const BG: Color32 = Color32::from_rgb(0x0D, 0x0E, 0x11);
/// Боковая панель, нижняя полоса.
pub const BG_SIDE: Color32 = Color32::from_rgb(0x11, 0x12, 0x16);
/// Карточки и панели поверх фона.
pub const SURFACE: Color32 = Color32::from_rgb(0x16, 0x18, 0x1D);
/// Окна, всплывающие меню, кнопки в покое.
pub const SURFACE_2: Color32 = Color32::from_rgb(0x1C, 0x1F, 0x25);
/// Наведение.
pub const SURFACE_3: Color32 = Color32::from_rgb(0x25, 0x29, 0x31);
/// Рамки и разделители.
pub const BORDER: Color32 = Color32::from_rgb(0x26, 0x2A, 0x31);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x35, 0x3A, 0x43);

pub const TEXT: Color32 = Color32::from_rgb(0xD4, 0xD7, 0xDC);
pub const TEXT_STRONG: Color32 = Color32::from_rgb(0xF4, 0xF5, 0xF7);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8E, 0x94, 0x9E);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x5C, 0x62, 0x6C);

/// Акцент — белый, как логотип.
pub const ACCENT: Color32 = Color32::WHITE;

pub const OK: Color32 = Color32::from_rgb(0x5B, 0xC2, 0x7E);
pub const WARN: Color32 = Color32::from_rgb(0xE2, 0xB0, 0x4A);
pub const ERR: Color32 = Color32::from_rgb(0xE5, 0x6B, 0x5D);

pub const R_WIDGET: u8 = 7;
pub const R_CARD: u8 = 10;
pub const R_WINDOW: u8 = 12;

/// Значки FiraCode Nerd Font (Material Design).
pub mod icon {
    pub const KEYS: &str = "\u{F030C}"; // nf-md-keyboard
    pub const PALETTE: &str = "\u{F03D8}"; // nf-md-palette
    /// Кнопка выбора значка: улыбка.
    pub const PALETTE_SMALL: &str = "\u{F0785}"; // nf-md-emoticon_happy_outline
    pub const SLEEP: &str = "\u{F04B2}"; // nf-md-sleep
    pub const DEVICE: &str = "\u{F0553}"; // nf-md-usb
    pub const PLUS: &str = "\u{F0415}"; // nf-md-plus
    pub const DELETE: &str = "\u{F01B4}"; // nf-md-delete
    pub const UP: &str = "\u{F005D}"; // nf-md-arrow_up
    pub const DOWN: &str = "\u{F0045}"; // nf-md-arrow_down
    pub const FOLDER: &str = "\u{F024B}"; // nf-md-folder
    pub const CLOSE: &str = "\u{F0156}"; // nf-md-close
    pub const STAR: &str = "\u{F04CE}"; // nf-md-star
    pub const MOON: &str = "\u{F0594}"; // nf-md-weather_night
    pub const SAVE: &str = "\u{F0193}"; // nf-md-content_save
    pub const UNDO: &str = "\u{F054C}"; // nf-md-undo
    pub const INFO: &str = "\u{F02FC}"; // nf-md-information
    pub const ALERT: &str = "\u{F0026}"; // nf-md-alert
    pub const COPY: &str = "\u{F018F}"; // nf-md-content_copy
    pub const PASTE: &str = "\u{F0192}"; // nf-md-content_paste
    pub const DUPLICATE: &str = "\u{F0191}"; // nf-md-content_duplicate
    pub const PLAY: &str = "\u{F040A}"; // nf-md-play
    pub const GOTO: &str = "\u{F0054}"; // nf-md-arrow_right
    pub const MERGE: &str = "\u{F09A6}"; // nf-md-table_merge_cells
    pub const SPLIT: &str = "\u{F09A7}"; // nf-md-table_split_cell
    pub const REDO: &str = "\u{F044E}"; // nf-md-redo
    pub const RENAME: &str = "\u{F03EB}"; // nf-md-pencil
    pub const STAR_OUTLINE: &str = "\u{F04D2}"; // nf-md-star_outline
    pub const FOLDER_OPEN: &str = "\u{F0770}"; // nf-md-folder_open
    pub const CHEVRON_RIGHT: &str = "\u{F0142}"; // nf-md-chevron_right
    pub const CHEVRON_DOWN: &str = "\u{F0140}"; // nf-md-chevron_down
    pub const DRIVE: &str = "\u{F02CA}"; // nf-md-harddisk
    pub const IMAGE: &str = "\u{F02E9}"; // nf-md-image
    pub const HOME: &str = "\u{F02DC}"; // nf-md-home
    pub const PICTURES: &str = "\u{F024F}"; // nf-md-folder_image
    pub const DOWNLOADS: &str = "\u{F01DA}"; // nf-md-download
    pub const DOCUMENTS: &str = "\u{F0219}"; // nf-md-file_document
    pub const DESKTOP: &str = "\u{F0379}"; // nf-md-monitor
    pub const CODE: &str = "\u{F0169}"; // nf-md-code_braces
}

fn stroke(width: f32, color: Color32) -> Stroke {
    Stroke::new(width, color)
}

/// Полужирный Inter (заголовки, акценты).
pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

// ── Установка ────────────────────────────────────────────────────────────────

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_global_style(style());
}

fn install_fonts(ctx: &egui::Context) {
    ctx.set_fonts(fonts(&[]));
}

/// Добавляет системные шрифты как запасные: в Inter и встроенных шрифтах egui нет,
/// например, «≽» и «⩊» из котика — без этого в полях ввода были бы квадратики.
pub fn add_fallback_fonts(ctx: &egui::Context, extra: &[(String, Vec<u8>, u32)]) {
    if !extra.is_empty() {
        ctx.set_fonts(fonts(extra));
    }
}

fn fonts(extra: &[(String, Vec<u8>, u32)]) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let font = |bytes: &'static [u8]| Arc::new(FontData::from_static(bytes));
    fonts.font_data.insert("Inter".into(), font(include_bytes!("fonts/Inter-Regular.ttf")));
    fonts.font_data.insert("Inter-SemiBold".into(), font(include_bytes!("fonts/Inter-SemiBold.ttf")));
    let fira: &'static [u8] = include_bytes!("fonts/FiraCode.ttf");
    fonts.font_data.insert("FiraCode".into(), font(fira));
    // Тот же FiraCode как запасной для значков внутри текста Inter: у него другая
    // высота строки, без поправки значки «проваливаются» ниже букв.
    fonts.font_data.insert(
        "FiraCode-Icons".into(),
        Arc::new(FontData::from_static(fira).tweak(FontTweak { y_offset_factor: -0.04, ..Default::default() })),
    );

    for (name, data, index) in extra {
        fonts.font_data.insert(name.clone(), Arc::new(FontData { index: *index, ..FontData::from_owned(data.clone()) }));
    }
    let extra_names: Vec<String> = extra.iter().map(|(n, _, _)| n.clone()).collect();

    let defaults = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let chain = |first: &str| -> Vec<String> {
        let mut v = vec![first.to_owned(), "FiraCode-Icons".to_owned()];
        v.extend(defaults.iter().cloned()); // эмодзи и прочее из встроенных egui
        v.extend(extra_names.iter().cloned());
        v
    };
    fonts.families.insert(FontFamily::Proportional, chain("Inter"));
    fonts.families.insert(semibold(), chain("Inter-SemiBold"));
    let mono = fonts.families.entry(FontFamily::Monospace).or_default();
    mono.insert(0, "FiraCode".into());
    mono.extend(extra_names.iter().cloned());
    fonts
}

fn style() -> egui::Style {
    let mut style = egui::Style {
        text_styles: [
            (TextStyle::Small, FontId::new(11.5, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Heading, FontId::new(20.0, semibold())),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into(),
        visuals: visuals(),
        ..Default::default()
    };
    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(8.0, 7.0);
    s.button_padding = Vec2::new(12.0, 5.0);
    s.interact_size = Vec2::new(36.0, 26.0);
    s.window_margin = Margin::same(16);
    s.menu_margin = Margin::same(6);
    s.indent = 16.0;
    s.icon_width = 16.0;
    s.icon_width_inner = 9.0;
    s.icon_spacing = 6.0;
    s.scroll.bar_width = 8.0;
    s.scroll.floating = true;
    style
}

fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    let round = CornerRadius::same(R_WIDGET);

    v.override_text_color = None;
    v.panel_fill = BG;
    v.window_fill = SURFACE_2;
    v.window_stroke = stroke(1.0, BORDER_STRONG);
    v.window_corner_radius = CornerRadius::same(R_WINDOW);
    v.window_shadow = Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(140) };
    v.popup_shadow = Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(120) };
    v.menu_corner_radius = CornerRadius::same(R_WIDGET + 1);
    v.extreme_bg_color = Color32::from_rgb(0x09, 0x0A, 0x0C); // поля ввода
    v.faint_bg_color = Color32::from_rgb(0x13, 0x15, 0x19);
    v.code_bg_color = SURFACE_2;
    v.hyperlink_color = Color32::from_rgb(0xC6, 0xCF, 0xDC);
    v.warn_fg_color = WARN;
    v.error_fg_color = ERR;
    v.text_cursor = TextCursorStyle { stroke: stroke(2.0, ACCENT), ..Default::default() };

    // Выделение: серое поле и белый текст (белое поле спрятало бы белый текст).
    v.selection.bg_fill = Color32::from_rgb(0x3A, 0x40, 0x4A);
    v.selection.stroke = stroke(1.0, ACCENT);

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.bg_stroke = stroke(1.0, BORDER);
    w.noninteractive.fg_stroke = stroke(1.0, TEXT);
    w.noninteractive.corner_radius = round;
    w.inactive.bg_fill = SURFACE_2;
    w.inactive.weak_bg_fill = SURFACE_2;
    w.inactive.bg_stroke = stroke(1.0, BORDER);
    w.inactive.fg_stroke = stroke(1.0, TEXT);
    w.inactive.corner_radius = round;
    w.inactive.expansion = 0.0;
    w.hovered.bg_fill = SURFACE_3;
    w.hovered.weak_bg_fill = SURFACE_3;
    w.hovered.bg_stroke = stroke(1.0, BORDER_STRONG);
    w.hovered.fg_stroke = stroke(1.5, TEXT_STRONG);
    w.hovered.corner_radius = round;
    w.hovered.expansion = 0.0;
    w.active.bg_fill = Color32::from_rgb(0x2E, 0x33, 0x3C);
    w.active.weak_bg_fill = Color32::from_rgb(0x2E, 0x33, 0x3C);
    w.active.bg_stroke = stroke(1.0, TEXT_DIM);
    w.active.fg_stroke = stroke(1.5, TEXT_STRONG);
    w.active.corner_radius = round;
    w.active.expansion = 0.0;
    w.open.bg_fill = SURFACE_2;
    w.open.weak_bg_fill = SURFACE_2;
    w.open.bg_stroke = stroke(1.0, BORDER_STRONG);
    w.open.fg_stroke = stroke(1.0, TEXT_STRONG);
    w.open.corner_radius = round;
    v
}

// ── Общие элементы ───────────────────────────────────────────────────────────

/// Заголовок страницы: значок, название, подпись под ним.
pub fn page_header(ui: &mut egui::Ui, icon: &str, title: &str, subtitle: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).size(20.0).color(TEXT_DIM));
        ui.add_space(2.0);
        ui.label(RichText::new(title).font(FontId::new(20.0, semibold())).color(TEXT_STRONG));
    });
    if !subtitle.is_empty() {
        ui.label(RichText::new(subtitle).color(TEXT_DIM));
    }
    ui.add_space(8.0);
}

/// Подзаголовок раздела внутри карточки.
pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(title).font(FontId::new(13.0, semibold())).color(TEXT_STRONG));
    ui.add_space(2.0);
}

/// Рамка карточки: чуть светлее фона, тонкая граница, скругление.
pub fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(SURFACE)
        .stroke(stroke(1.0, BORDER))
        .corner_radius(CornerRadius::same(R_CARD))
        .inner_margin(Margin::same(14))
}

/// Главная кнопка: белая с тёмным текстом — одна на экран, для основного действия.
pub fn primary_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(BG).font(FontId::new(14.0, semibold())))
        .fill(ACCENT)
        .stroke(Stroke::NONE)
}

/// Кнопка-значок с подсказкой (у неактивной подсказка тоже видна — объясняет, почему).
pub fn icon_button(ui: &mut egui::Ui, enabled: bool, icon: &str, tip: &str) -> egui::Response {
    let button = egui::Button::new(RichText::new(icon).size(15.0)).min_size(Vec2::new(30.0, 26.0));
    let r = ui.add_enabled(enabled, button);
    if enabled { r.on_hover_text(tip) } else { r.on_disabled_hover_text(tip) }
}

/// Кнопка опасного действия: красная.
pub fn danger_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(BG).font(FontId::new(14.0, semibold()))).fill(ERR).stroke(Stroke::NONE)
}

/// Пункт бокового меню: значок и подпись; выбранный — светлый фон и белая полоска слева.
pub fn nav_item(ui: &mut egui::Ui, icon: &str, label: &str, selected: bool) -> egui::Response {
    let size = Vec2::new(ui.available_width(), 34.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let hovered = resp.hovered();
        if selected {
            p.rect_filled(rect, CornerRadius::same(R_WIDGET), SURFACE_3);
            let bar = egui::Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 8.0), Vec2::new(3.0, rect.height() - 16.0));
            p.rect_filled(bar, CornerRadius::same(2), ACCENT);
        } else if hovered {
            p.rect_filled(rect, CornerRadius::same(R_WIDGET), SURFACE_2);
        }
        let color = if selected || hovered { TEXT_STRONG } else { TEXT_DIM };
        let y = rect.center().y;
        p.text(egui::pos2(rect.left() + 16.0, y), egui::Align2::LEFT_CENTER, icon, FontId::new(16.0, FontFamily::Proportional), color);
        let font = if selected { FontId::new(14.0, semibold()) } else { FontId::new(14.0, FontFamily::Proportional) };
        p.text(egui::pos2(rect.left() + 42.0, y), egui::Align2::LEFT_CENTER, label, font, color);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Плашка-пояснение: значок и текст на чуть подкрашенном фоне цвета `color`.
pub fn notice(ui: &mut egui::Ui, color: Color32, icon: &str, text: &str) {
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.07))
        .stroke(stroke(1.0, color.gamma_multiply(0.28)))
        .corner_radius(CornerRadius::same(R_WIDGET))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new(icon).color(color));
                ui.add(egui::Label::new(RichText::new(text).size(12.5).color(TEXT)).wrap());
            });
        });
}

/// Плашка с кнопкой справа (например, «Показать»). Возвращает, нажата ли кнопка.
pub fn notice_action(ui: &mut egui::Ui, color: Color32, icon: &str, text: &str, action: &str) -> bool {
    let mut clicked = false;
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.07))
        .stroke(stroke(1.0, color.gamma_multiply(0.28)))
        .corner_radius(CornerRadius::same(R_WIDGET))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new(icon).color(color));
                let button_w = 110.0;
                ui.scope(|ui| {
                    ui.set_max_width((ui.available_width() - button_w).max(80.0));
                    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(TEXT)).wrap());
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    clicked = ui.button(action).clicked();
                });
            });
        });
    clicked
}

/// «Таблетка» со статусом: точка и подпись.
pub fn status_pill(ui: &mut egui::Ui, color: Color32, text: &str) -> egui::Response {
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.12))
        .stroke(stroke(1.0, color.gamma_multiply(0.35)))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new("●").size(10.0).color(color));
                ui.label(RichText::new(text).size(12.5).color(TEXT_STRONG));
            });
        })
        .response
}

/// Приглушённая подсказка.
pub fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(TEXT_FAINT)).wrap());
}
