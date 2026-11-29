//! Разделы «Тема», «Сон» и «Устройство».

use std::path::Path;

use eframe::egui::{self, CornerRadius, Id, RichText, Ui, Vec2, load::SizedTexture};

use super::{
    App, SAMPLE_PAGE, Section,
    inspector::{self, card, grid, label},
    theme::{self, icon},
};
use crate::config::{Color, SleepConfig, Theme};

impl App {
    pub(super) fn theme_section(&mut self, ui: &mut Ui) {
        theme::page_header(ui, icon::PALETTE, "Тема", "Цвета и шрифт плиток. Ниже — как выглядит открытая страница.");
        let system = self.system_theme.clone();
        card(ui, "Оформление", |ui| {
            if let Some(sys) = &system {
                let mut inherit = self.cfg.theme.is_none();
                ui.horizontal(|ui| {
                    if ui.radio_value(&mut inherit, true, "как в системе (тема bash-theme)").changed() || ui.radio_value(&mut inherit, false, "своя").changed() {
                        self.cfg.theme = if inherit { None } else { Some(sys.clone()) };
                    }
                });
                if inherit {
                    ui.horizontal(|ui| {
                        for (c, name) in [(sys.background, "фон"), (sys.foreground, "текст"), (sys.accent, "полосы")] {
                            inspector::swatch(ui, c, 22.0);
                            ui.label(RichText::new(name).color(theme::TEXT_DIM));
                            ui.add_space(8.0);
                        }
                    });
                    theme::hint(ui, "Меняется вместе с `bash-theme set` — после пересборки NixOS.");
                }
            }
            // Своя тема. Без системной показываем умолчания, но в конфиг пишем,
            // только когда что-то поменяли: просто открыть вкладку — не правка.
            let fonts = self.fonts.clone();
            if self.cfg.theme.is_some() || system.is_none() {
                let mut edited = self.cfg.theme.clone().unwrap_or_default();
                let t = &mut edited;
                ui.add_space(4.0);
                grid(ui, Id::unique("theme"), |ui| {
                    label(ui, "Фон");
                    color(ui, &mut t.background);
                    ui.end_row();
                    label(ui, "Текст");
                    color(ui, &mut t.foreground);
                    ui.end_row();
                    label(ui, "Полосы виджетов");
                    color(ui, &mut t.accent);
                    ui.end_row();
                    label(ui, "Шрифт");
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
                if self.cfg.theme.as_ref() != Some(&edited) && (self.cfg.theme.is_some() || edited != Theme::default()) {
                    self.cfg.theme = Some(edited);
                }
            }
        });
        card(ui, "Образец", |ui| {
            ui.horizontal(|ui| {
                for (slot, caption) in [(0, "текст"), (1, "значок и подпись"), (2, "полоса виджета")] {
                    ui.vertical(|ui| {
                        let size = Vec2::splat(crate::panel::KEY_IMAGE_SIZE as f32);
                        match self.preview.frame(SAMPLE_PAGE, slot) {
                            Some((tex, _)) => {
                                ui.add(egui::Image::from_texture(SizedTexture::new(tex.id(), size)).corner_radius(CornerRadius::same(6)));
                            }
                            None => {
                                let (r, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                                ui.painter().rect_filled(r, 6, theme::SURFACE_2);
                            }
                        }
                        ui.label(RichText::new(caption).size(12.0).color(theme::TEXT_FAINT));
                    });
                    ui.add_space(10.0);
                }
            });
        });
        theme::hint(ui, "Ниже — открытая страница целиком.");
        self.board(ui, false);
    }

    pub(super) fn sleep_section(&mut self, ui: &mut Ui) {
        theme::page_header(ui, icon::SLEEP, "Сон", "Своя страница, пока панелью и ПК не пользуются, и перед сном ПК.");
        let pages = self.page_names();
        let first = self.cfg.page.keys().next().cloned().unwrap_or_default();
        let mut open_page = None;
        card(ui, "Режим сна", |ui| {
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
            grid(ui, Id::unique("sleep"), |ui| {
                label(ui, "Страница");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("sleep-page").selected_text(sleep.page.clone()).width(200.0).show_ui(ui, |ui| {
                        for p in &pages {
                            ui.selectable_value(&mut sleep.page, p.clone(), p);
                        }
                    });
                    if theme::icon_button(ui, true, icon::RENAME, "Открыть эту страницу в «Кнопках»").clicked() {
                        open_page = Some(sleep.page.clone());
                    }
                });
                ui.end_row();
                label(ui, "Засыпать");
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
                label(ui, "Яркость во сне");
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
                label(ui, "Запреты");
                ui.checkbox(&mut sleep.respect_inhibitors, "не засыпать, пока приложения запрещают бездействие (видео, звонок)");
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let running = self.status.running;
                if ui.add_enabled(running, egui::Button::new(format!("{} Усыпить сейчас", icon::SLEEP))).clicked() {
                    super::daemon_command("sleep");
                }
                if ui.add_enabled(running, egui::Button::new("Разбудить")).clicked() {
                    super::daemon_command("wake");
                }
                if !running {
                    theme::hint(ui, "демон не запущен");
                }
            });
            theme::hint(ui, "Будит любое нажатие (команда кнопки при этом не срабатывает), возвращение к ПК и выход ПК из сна. Сохрани, чтобы демон узнал о новых настройках.");
        });
        if let Some(page) = open_page {
            self.section = Section::Keys;
            self.set_page(page);
            return;
        }
        if let Some(sleep) = &self.cfg.sleep
            && self.cfg.page.contains_key(&sleep.page)
        {
            let (keep, sleep_page) = (self.page.clone(), sleep.page.clone());
            self.page = sleep_page;
            self.board(ui, false);
            self.page = keep;
        }
    }

    pub(super) fn device_section(&mut self, ui: &mut Ui) {
        theme::page_header(ui, icon::DEVICE, "Устройство", "Демон, панель и общие настройки.");
        let status = self.status.clone();
        card(ui, "Демон", |ui| {
            ui.horizontal_wrapped(|ui| {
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
                theme::hint(ui, "Запуск: systemctl --user start voidpanel (с NixOS-модулем или своим сервисом) или просто `voidpanel` в терминале.");
            } else if status.known && !status.panel {
                theme::hint(ui, "Панель не видна: проверь кабель и доступ к /dev/hidraw* (udev-правило из README).");
            }
            theme::hint(ui, "Сохранение само перечитывает конфиг в демоне — перезапускать ничего не нужно.");
        });

        card(ui, "Общее", |ui| {
            grid(ui, Id::unique("general"), |ui| {
                label(ui, "Яркость");
                ui.add(egui::Slider::new(&mut self.cfg.brightness, 0..=100).suffix("%"));
                ui.end_row();
                label(ui, "Язык дат");
                inspector::text(ui, &mut self.cfg.locale, "как в системе (например, ru_RU)");
                ui.end_row();
            });
            theme::hint(ui, "Стартовая страница выбирается в «Кнопках» — звёздочкой у вкладок.");
        });

        card(ui, "Файлы", |ui| {
            let home = std::env::var("HOME").unwrap_or_default();
            let short = |p: &Path| p.display().to_string().replace(&home, "~");
            grid(ui, Id::unique("files"), |ui| {
                label(ui, "Свой конфиг");
                let user = self.source.user_path();
                ui.horizontal(|ui| {
                    ui.label(format!("{}{}", short(user), if user.exists() { "" } else { "  (ещё нет)" }));
                    if let Some(dir) = user.parent().filter(|d| d.exists())
                        && theme::icon_button(ui, true, icon::FOLDER_OPEN, "Открыть папку").clicked()
                    {
                        super::run_detached(&format!("xdg-open '{}'", dir.display().to_string().replace('\'', r"'\''")));
                    }
                });
                ui.end_row();
                if let Some(sys) = self.source.system_path() {
                    label(ui, "Системный");
                    ui.label(short(sys));
                    ui.end_row();
                }
            });
            if self.source.system_path().is_some() {
                let text = if self.source.user_path().exists() {
                    "Панель работает по своему файлу. Тема берётся из системного, пока в своём её нет."
                } else {
                    "Своего файла пока нет — панель работает по системному. Первое сохранение создаст свой."
                };
                theme::hint(ui, text);
            }
        });
    }
}

fn color(ui: &mut Ui, c: &mut Color) {
    inspector::color_edit(ui, c);
}
