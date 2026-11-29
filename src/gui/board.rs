//! Раздел «Кнопки»: вкладки страниц и макет панели. На макете выбирают плитки
//! (Ctrl+клик — несколько), перетаскивают их с места на место и видят, что где делает.

use std::{collections::HashMap, time::Duration};

use eframe::egui::{self, Color32, CornerRadius, Id, Rect, RichText, Sense, Ui, Vec2, load::SizedTexture};

use super::{App, Dialog, Selection, edit, theme::{self, icon}};
use crate::{
    config::Place,
    panel::{COLS, KEY_IMAGE_SIZE, SIDE_IMAGE_SIZE, SLOTS, Target},
};

/// Что известно о месте до отрисовки — чтобы не держать конфиг занятым, пока рисуем.
#[derive(Clone, Copy, Default)]
struct SlotInfo {
    span: Option<usize>,
    /// Обычная плитка с настройками (её можно перетащить).
    filled: bool,
    command: bool,
    goto: bool,
}

impl App {
    pub(super) fn keys_section(&mut self, ui: &mut Ui) {
        theme::page_header(ui, icon::KEYS, "Кнопки", "Выбери кнопку или плитку экранчика — её настройки появятся справа.");
        self.pages_bar(ui);
        ui.add_space(10.0);
        self.board(ui, true);
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let running = self.status.running;
            let r = ui.add_enabled(running, egui::Checkbox::new(&mut self.mirror, "показывать эту страницу на панели"));
            if r.changed() && self.mirror {
                super::daemon_command(&format!("page {}", self.page));
            }
            if !running {
                r.on_disabled_hover_text("Демон не запущен");
            }
        });
        theme::hint(
            ui,
            "Ctrl+клик — выбрать несколько · перетащи плитку — поменять местами · Del — очистить · Ctrl+C / Ctrl+V — копировать и вставить · стрелки — соседняя кнопка",
        );
        ui.add_space(8.0);
        self.problem_notice(ui);
        if !self.source.user_path().exists() && self.source.system_path().is_some() {
            theme::notice(
                ui,
                theme::WARN,
                icon::INFO,
                "Сейчас панель работает по системному конфигу из NixOS. После сохранения она перейдёт на твой файл; тема — по-прежнему из системы, пока на вкладке «Тема» не выбрана своя.",
            );
        }
    }

    /// Ошибка конфига: где она и кнопка «Показать», если это конкретная плитка.
    fn problem_notice(&mut self, ui: &mut Ui) {
        let Some(problem) = self.preview.error.clone() else { return };
        let Some(place) = &problem.place else {
            theme::notice(ui, theme::ERR, icon::ALERT, &problem.text);
            return;
        };
        let (page, what) = match place {
            Place::Tile { page, target } => (page, target.to_string()),
            Place::Span { page, index } => (page, format!("растяжка {}", index + 1)),
        };
        let text = format!("Страница «{page}», {what}: {}", problem.detail);
        if theme::notice_action(ui, theme::ERR, icon::ALERT, &text, "Показать") {
            self.reveal(place);
        }
    }

    /// Вкладки страниц и действия над открытой страницей.
    fn pages_bar(&mut self, ui: &mut Ui) {
        let names = self.page_names();
        let start = self.cfg.start_page.clone();
        let sleep = self.cfg.sleep.as_ref().map(|s| s.page.clone());
        ui.horizontal_wrapped(|ui| {
            for name in &names {
                let mut label = name.clone();
                let mut tip = Vec::new();
                if *name == start {
                    label = format!("{} {label}", icon::STAR);
                    tip.push("стартовая — с неё панель начинает");
                }
                if sleep.as_deref() == Some(name.as_str()) {
                    label = format!("{} {label}", icon::MOON);
                    tip.push("показывается во сне");
                }
                tip.push("двойной клик — переименовать");
                let r = ui.selectable_label(self.page == *name, label).on_hover_text(tip.join("\n"));
                if r.clicked() {
                    self.set_page(name.clone());
                }
                if r.double_clicked() {
                    self.dialog = Some(Dialog::Rename { old: name.clone(), new: name.clone() });
                }
            }
            if theme::icon_button(ui, true, icon::PLUS, "Новая страница").clicked() {
                self.dialog = Some(Dialog::NewPage(String::new()));
            }
            ui.separator();
            let current = self.page.clone();
            let is_start = current == start;
            let star = if is_start { icon::STAR } else { icon::STAR_OUTLINE };
            let tip = if is_start { "Это стартовая страница" } else { "Сделать стартовой — с неё панель начинает" };
            if theme::icon_button(ui, !is_start, star, tip).clicked() {
                self.cfg.start_page = current.clone();
            }
            if theme::icon_button(ui, true, icon::RENAME, "Переименовать страницу").clicked() {
                self.dialog = Some(Dialog::Rename { old: current.clone(), new: current.clone() });
            }
            if theme::icon_button(ui, true, icon::DUPLICATE, "Копия страницы").clicked() {
                self.history.split();
                if let Some(new) = edit::duplicate_page(&mut self.cfg, &current) {
                    self.set_page(new);
                }
            }
            let last = names.len() <= 1;
            let tip = if last { "Последнюю страницу удалить нельзя" } else { "Удалить страницу" };
            if theme::icon_button(ui, !last, icon::DELETE, tip).clicked() {
                self.dialog = Some(Dialog::Delete(current));
            }
        });
    }

    /// Макет панели: 5×3 кнопок и экранчик справа, в том виде, как их нарисует демон.
    /// `interactive = false` — только посмотреть (в разделах «Тема» и «Сон»).
    pub(super) fn board(&mut self, ui: &mut Ui, interactive: bool) {
        const GAP: f32 = 14.0;
        const PAD: f32 = 20.0;
        let key = KEY_IMAGE_SIZE as f32;
        let side = SIDE_IMAGE_SIZE as f32;
        let natural = Vec2::new(PAD * 2.0 + key * COLS as f32 + GAP * (COLS as f32 - 1.0) + GAP * 1.6 + side + 16.0, PAD * 2.0 + key * 3.0 + GAP * 2.0);
        // В «Теме» и «Сне» макет — только посмотреть: натуральной величины хватает.
        let max = if interactive { 1.3 } else { 1.0 };
        let scale = (ui.available_width() / natural.x).clamp(0.25, max);
        let (body, _) = ui.allocate_exact_size(natural * scale, Sense::hover());
        let page = self.page.clone();
        let painter = ui.painter_at(body.intersect(ui.clip_rect()));
        painter.rect(body, CornerRadius::same(18), Color32::from_rgb(0x07, 0x08, 0x0A), egui::Stroke::new(1.0, theme::BORDER), egui::StrokeKind::Inside);

        let k = key * scale;
        let origin = body.min + Vec2::splat(PAD * scale);
        let strip_x = origin.x + (key * COLS as f32 + GAP * (COLS as f32 - 1.0) + GAP * 1.6) * scale;
        let strip = Rect::from_min_size(egui::pos2(strip_x - 8.0 * scale, origin.y - 6.0 * scale), Vec2::new(side * scale + 16.0 * scale, (key * 3.0 + GAP * 2.0 + 12.0) * scale));
        painter.rect_filled(strip, CornerRadius::same(10), Color32::from_rgb(0x03, 0x03, 0x04));

        let rect_of = |target: Target| match target {
            Target::Key(i) => Rect::from_min_size(origin + Vec2::new(f32::from(i % COLS) * (key + GAP), f32::from(i / COLS) * (key + GAP)) * scale, Vec2::splat(k)),
            Target::Side(t) => Rect::from_min_size(egui::pos2(strip_x, origin.y + (f32::from(t) * (key + GAP) + (key - side) / 2.0) * scale), Vec2::splat(side * scale)),
        };

        // Всё про места — заранее.
        let mut info = [SlotInfo::default(); SLOTS];
        let mut span_places: Vec<Vec<Target>> = Vec::new();
        if let Some(p) = self.cfg.page.get(&page) {
            for (i, span) in p.span.iter().enumerate() {
                for t in span.targets() {
                    if t.slot() < SLOTS {
                        info[t.slot()] = SlotInfo { span: Some(i), filled: false, command: span.command.is_some(), goto: span.page.is_some() };
                    }
                }
                span_places.push(span.targets());
            }
            for (slot, si) in info.iter_mut().enumerate() {
                if si.span.is_none()
                    && let Some(tile) = edit::tile_get(p, Target::from_slot(slot))
                {
                    *si = SlotInfo { span: None, filled: true, command: tile.command.is_some(), goto: tile.page.is_some() };
                }
            }
        }
        // Где ошибка — обводим красным.
        let bad: Vec<Target> = match self.preview.error.as_ref().and_then(|e| e.place.as_ref()) {
            Some(Place::Tile { page: p, target }) if *p == page => vec![*target],
            Some(Place::Span { page: p, index }) if *p == page => span_places.get(*index).cloned().unwrap_or_default(),
            _ => Vec::new(),
        };
        // Порядковые номера: у выбранной растяжки и у нескольких выбранных плиток
        // (в этом порядке они встанут в растяжку).
        let order: HashMap<Target, usize> = match &self.selection {
            Some(Selection::Span(i)) if interactive => span_places.get(*i).map(|v| v.iter().enumerate().map(|(n, t)| (*t, n + 1)).collect()).unwrap_or_default(),
            Some(Selection::Tiles(v)) if interactive && v.len() > 1 => v.iter().enumerate().map(|(n, t)| (*t, n + 1)).collect(),
            _ => HashMap::new(),
        };
        let hover_pos = ui.input(|i| i.pointer.hover_pos());
        let hovered_span = hover_pos.and_then(|pos| (0..SLOTS).find(|&s| rect_of(Target::from_slot(s)).contains(pos))).and_then(|s| info[s].span);
        let dragging = egui::DragAndDrop::payload::<Target>(ui.ctx()).map(|t| *t);
        let multi = ui.input(|i| i.modifiers.command || i.modifiers.shift);

        let mut next_frame: Option<Duration> = None;
        for (slot, &si) in info.iter().enumerate() {
            let target = Target::from_slot(slot);
            let rect = rect_of(target);
            let sense = if interactive { Sense::click_and_drag() } else { Sense::hover() };
            let resp = ui.interact(rect, Id::unique(("board-slot", interactive, slot)), sense);

            let dimmed = dragging == Some(target);
            match self.preview.frame(&page, slot) {
                Some((tex, left)) => {
                    let tint = if dimmed { Color32::from_white_alpha(70) } else { Color32::WHITE };
                    egui::Image::from_texture(SizedTexture::new(tex.id(), rect.size())).corner_radius(CornerRadius::same(6)).tint(tint).paint_at(ui, rect);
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

            // Что делает нажатие — значок в правом верхнем углу (внизу бывает подпись):
            // на пустой с виду кнопке тоже видно, что она что-то делает.
            if matches!(target, Target::Key(_)) && (si.command || si.goto) {
                let glyphs = match (si.command, si.goto) {
                    (true, true) => format!("{}{}", icon::PLAY, icon::GOTO),
                    (true, false) => icon::PLAY.to_string(),
                    _ => icon::GOTO.to_string(),
                };
                badge(&painter, rect.right_top() + Vec2::new(-3.0, 3.0), egui::Align2::RIGHT_TOP, &glyphs, theme::TEXT_DIM);
            }
            if let Some(n) = order.get(&target) {
                badge(&painter, rect.left_top() + Vec2::new(3.0, 3.0), egui::Align2::LEFT_TOP, &n.to_string(), theme::TEXT_STRONG);
            }

            let selected = match &self.selection {
                Some(Selection::Tiles(v)) => si.span.is_none() && v.contains(&target),
                Some(Selection::Span(i)) => si.span == Some(*i),
                None => false,
            };
            if bad.contains(&target) {
                painter.rect_stroke(rect.expand(2.0), CornerRadius::same(8), egui::Stroke::new(2.0, theme::ERR), egui::StrokeKind::Outside);
            } else if selected {
                painter.rect_stroke(rect.expand(2.0), CornerRadius::same(8), egui::Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Outside);
            } else if resp.hovered() || (si.span.is_some() && si.span == hovered_span) {
                painter.rect_stroke(rect.expand(1.0), CornerRadius::same(7), egui::Stroke::new(1.5, theme::BORDER_STRONG), egui::StrokeKind::Outside);
            }

            // Перетаскивание: обычную плитку — на любое место.
            if si.filled {
                resp.dnd_set_drag_payload(target);
            }
            if let Some(from) = resp.dnd_hover_payload::<Target>()
                && *from != target
            {
                let ok = si.span.is_none();
                let color = if ok { theme::ACCENT } else { theme::ERR };
                painter.rect_filled(rect, CornerRadius::same(6), color.gamma_multiply(0.15));
                painter.rect_stroke(rect.expand(2.0), CornerRadius::same(8), egui::Stroke::new(2.0, color), egui::StrokeKind::Outside);
            }
            if let Some(from) = resp.dnd_release_payload::<Target>() {
                self.move_tile(*from, target);
            }

            if resp.clicked() || (resp.secondary_clicked() && !self.selection_covers(target, si.span)) {
                self.select_on_board(target, si.span, multi && resp.clicked());
            }
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            resp.context_menu(|ui| self.board_menu(ui));
        }

        // Плитка «в руке» едет за курсором.
        if interactive
            && let (Some(from), Some(pos)) = (dragging, hover_pos)
            && let Some((tex, _)) = self.preview.frame(&page, from.slot())
        {
            let size = rect_of(from).size() * 0.9;
            let layer = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::unique("board-drag")));
            let r = Rect::from_center_size(pos, size);
            layer.image(tex.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::from_white_alpha(220));
            layer.rect_stroke(r, CornerRadius::same(6), egui::Stroke::new(1.5, theme::ACCENT), egui::StrokeKind::Outside);
        }
        if let Some(left) = next_frame {
            ui.ctx().request_repaint_after(left);
        }
    }

    fn selection_covers(&self, target: Target, span: Option<usize>) -> bool {
        match (&self.selection, span) {
            (Some(Selection::Span(i)), Some(s)) => *i == s,
            (Some(Selection::Tiles(v)), None) => v.contains(&target),
            _ => false,
        }
    }

    /// Клик по месту. С Ctrl/Shift обычные плитки добавляются к выбору или убираются из него.
    fn select_on_board(&mut self, target: Target, span: Option<usize>, toggle: bool) {
        self.selection = match (span, toggle, self.selection.take()) {
            (Some(i), _, _) => Some(Selection::Span(i)),
            (None, true, Some(Selection::Tiles(mut v))) => {
                match v.iter().position(|&t| t == target) {
                    Some(i) => {
                        v.remove(i);
                    }
                    None => v.push(target),
                }
                (!v.is_empty()).then_some(Selection::Tiles(v))
            }
            (None, _, _) => Some(Selection::Tiles(vec![target])),
        };
    }

    /// Меню по правой кнопке — те же действия, что в инспекторе, для выбранного.
    fn board_menu(&mut self, ui: &mut Ui) {
        let has_clip = self.clipboard.is_some();
        match self.selection.clone() {
            Some(Selection::Tiles(v)) if v.len() == 1 => {
                let filled = self.cfg.page.get(&self.page).and_then(|p| edit::tile_get(p, v[0])).is_some();
                if ui.add_enabled(filled, egui::Button::new("Копировать").shortcut_text("Ctrl+C")).clicked() {
                    self.copy_selection(ui.ctx());
                    ui.close();
                }
                if ui.add_enabled(has_clip, egui::Button::new("Вставить").shortcut_text("Ctrl+V")).clicked() {
                    self.paste_into_selection(None);
                    ui.close();
                }
                if ui.add_enabled(filled, egui::Button::new("Очистить").shortcut_text("Del")).clicked() {
                    self.clear_selection();
                    ui.close();
                }
                ui.separator();
                if ui.button("Растянуть текст на несколько мест").clicked() {
                    self.merge_selection();
                    ui.close();
                }
            }
            Some(Selection::Tiles(_)) => {
                if ui.button("Объединить в растяжку").clicked() {
                    self.merge_selection();
                    ui.close();
                }
                if ui.add_enabled(has_clip, egui::Button::new("Вставить во все").shortcut_text("Ctrl+V")).clicked() {
                    self.paste_into_selection(None);
                    ui.close();
                }
                if ui.add(egui::Button::new("Очистить все").shortcut_text("Del")).clicked() {
                    self.clear_selection();
                    ui.close();
                }
            }
            Some(Selection::Span(_)) => {
                if ui.button("Разбить на отдельные плитки").clicked() {
                    self.split_selection();
                    ui.close();
                }
                if ui.add(egui::Button::new("Удалить растяжку").shortcut_text("Del")).clicked() {
                    self.clear_selection();
                    ui.close();
                }
            }
            None => {
                ui.label(RichText::new("Ничего не выбрано").color(theme::TEXT_FAINT));
            }
        }
    }
}

/// Маленькая плашка в углу плитки: номер места или значок действия.
fn badge(painter: &egui::Painter, at: egui::Pos2, align: egui::Align2, text: &str, color: Color32) {
    let galley = painter.layout_no_wrap(text.to_string(), egui::FontId::proportional(11.0), color);
    let size = galley.size() + Vec2::new(8.0, 2.0);
    let rect = align.anchor_size(at, Vec2::new(size.x.max(size.y), size.y));
    painter.rect_filled(rect, CornerRadius::same(5), Color32::from_black_alpha(190));
    painter.galley(rect.center() - galley.size() / 2.0, galley, color);
}
