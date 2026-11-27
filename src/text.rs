//! Текст на плитках: системные шрифты через fontconfig, недостающие символы
//! (например, «⩊» из котика) подставляются из любого шрифта, где они есть.

use cosmic_text::{Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap};
use image::{Rgb, RgbImage};

/// Мельче этого текст не ужимаем — дальше он всё равно нечитаем.
const MIN_SIZE: f32 = 7.0;
const LINE_HEIGHT: f32 = 1.15;

pub struct TextStyle<'a> {
    pub color: Rgb<u8>,
    /// Семейство шрифта; `None` — системный sans-serif.
    pub font: Option<&'a str>,
    /// Фиксированный размер; `None` — подобрать самый крупный, который влезает.
    pub size: Option<f32>,
}

#[derive(Clone, Copy)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

pub struct TextRenderer {
    fonts: FontSystem,
    cache: SwashCache,
}

impl TextRenderer {
    /// Сканирует системные шрифты — это небыстро, создавать один раз.
    pub fn new() -> Self {
        Self { fonts: FontSystem::new(), cache: SwashCache::new() }
    }

    /// Семейства установленных шрифтов, по алфавиту (для выбора в редакторе).
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn families(&self) -> Vec<String> {
        let mut names: Vec<String> = self.fonts.db().faces().filter_map(|f| f.families.first().map(|(n, _)| n.clone())).collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        names
    }

    /// Файл шрифта (данные и номер в коллекции) по имени семейства — чтобы редактор мог
    /// показать в своих полях символы, которых нет в его встроенных шрифтах.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn font_data(&self, family: &str) -> Option<(Vec<u8>, u32)> {
        use cosmic_text::fontdb::{Family as DbFamily, Query};
        let db = self.fonts.db();
        let id = db.query(&Query { families: &[DbFamily::Name(family)], ..Default::default() })?;
        db.with_face_data(id, |data, index| (data.to_vec(), index))
    }

    /// Рисует `text` по центру `rect`, перенося по словам.
    /// Без фиксированного размера начинает с `max_size` и ужимает, пока не влезет.
    pub fn draw(&mut self, img: &mut RgbImage, rect: Rect, text: &str, style: &TextStyle, max_size: f32) {
        let attrs = attrs(style);
        let size = style.size.unwrap_or_else(|| self.fit_with(text, &attrs, rect, max_size));
        let (mut buffer, h) = self.layout(text, &attrs, size, rect.w as f32);

        let dx = rect.x as i32;
        let dy = rect.y as i32 + ((rect.h as f32 - h) / 2.0).round() as i32;
        let [r, g, b] = style.color.0;
        let (iw, ih) = (img.width() as i32, img.height() as i32);
        buffer.draw(&mut self.fonts, &mut self.cache, Color::rgb(r, g, b), |x, y, w, h, c| {
            let a = u16::from(c.a());
            if a == 0 {
                return;
            }
            for py in (dy + y).max(0)..(dy + y + h as i32).min(ih) {
                for px in (dx + x).max(0)..(dx + x + w as i32).min(iw) {
                    let p = img.get_pixel_mut(px as u32, py as u32);
                    for (dst, src) in p.0.iter_mut().zip([c.r(), c.g(), c.b()]) {
                        *dst = ((u16::from(src) * a + u16::from(*dst) * (255 - a)) / 255) as u8;
                    }
                }
            }
        });
    }

    /// Самый крупный размер не больше `max_size`, при котором `text` влезает в `rect`.
    pub fn fit_size(&mut self, text: &str, rect: Rect, style: &TextStyle, max_size: f32) -> f32 {
        self.fit_with(text, &attrs(style), rect, max_size)
    }

    fn fit_with(&mut self, text: &str, attrs: &Attrs, rect: Rect, max_size: f32) -> f32 {
        let mut size = max_size;
        while size > MIN_SIZE {
            let (buffer, h) = self.layout(text, attrs, size, rect.w as f32);
            let w = buffer.layout_runs().map(|r| r.line_w).fold(0.0, f32::max);
            if w <= rect.w as f32 && h <= rect.h as f32 {
                break;
            }
            size = (size - 1.0).max(MIN_SIZE);
        }
        size
    }

    /// Раскладка текста при заданном размере; возвращает буфер и высоту текста.
    fn layout(&mut self, text: &str, attrs: &Attrs<'_>, size: f32, width: f32) -> (Buffer, f32) {
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, size * LINE_HEIGHT));
        buffer.set_size(Some(width), None);
        buffer.set_wrap(Wrap::Word);
        buffer.set_text(text, attrs, Shaping::Advanced, Some(Align::Center));
        buffer.shape_until_scroll(&mut self.fonts, false);
        let h = buffer.layout_runs().map(|r| r.line_top + r.line_height).fold(0.0, f32::max);
        (buffer, h)
    }
}

fn attrs<'a>(style: &TextStyle<'a>) -> Attrs<'a> {
    match style.font {
        Some(name) => Attrs::new().family(Family::Name(name)),
        None => Attrs::new().family(Family::SansSerif),
    }
}
