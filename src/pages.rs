//! Сборка страниц из конфига. Обычные плитки сразу превращаются в готовые JPEG-кадры;
//! виджеты хранят заготовку (картинки уже вписаны в плитку) и перерисовываются,
//! когда меняется значение или сработавшее условие.

use std::{collections::HashMap, str::FromStr, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use chrono::Locale;
use image::{Rgb, RgbImage, RgbaImage};

use crate::{
    config::{Config, Recolor, RuleConfig, SpanConfig, Theme, TileConfig, WidgetKind},
    media::{self, Frame},
    panel::{SLOTS, Target},
    text::{Rect, TextRenderer, TextStyle},
    widgets::{Condition, Reading, Source},
};

/// Самый крупный шрифт для текста на всю плитку.
const MAX_TEXT_SIZE: f32 = 30.0;
/// Самый крупный шрифт у растяжки: там на кнопке всего пара символов.
const MAX_SPAN_SIZE: f32 = 64.0;
/// Самый крупный значок (`icon`).
const MAX_ICON_SIZE: f32 = 60.0;
/// Самый крупный шрифт подписи под картинкой.
const MAX_CAPTION_SIZE: f32 = 14.0;
const TEXT_PADDING: u32 = 4;
/// Высота зоны под полосу виджета.
const BAR_ZONE: u32 = 11;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Готовая картинка места.
#[derive(Clone)]
pub enum Visual {
    Static(Arc<[u8]>),
    Animated(Arc<[Frame]>),
}

impl Visual {
    pub fn frame(&self, pos: usize) -> &[u8] {
        match self {
            Visual::Static(jpeg) => jpeg,
            Visual::Animated(frames) => &frames[pos % frames.len()].jpeg,
        }
    }

    /// Какой кадр показывать через `elapsed` после начала анимации и сколько ему ещё осталось.
    /// Время общее для всех мест, поэтому анимации с одинаковыми задержками идут в ногу.
    pub fn frame_at(&self, elapsed: Duration) -> (usize, Option<Duration>) {
        let Visual::Animated(frames) = self else { return (0, None) };
        let total: Duration = frames.iter().map(|f| f.delay).sum();
        if total.is_zero() {
            return (0, None);
        }
        let mut t = Duration::from_nanos((elapsed.as_nanos() % total.as_nanos()) as u64);
        for (i, f) in frames.iter().enumerate() {
            if t < f.delay {
                return (i, Some(f.delay - t));
            }
            t -= f.delay;
        }
        (0, Some(frames[0].delay))
    }
}

pub enum Content {
    Static(Visual),
    Widget(Box<Widget>),
}

pub struct Tile {
    pub content: Content,
    pub command: Option<String>,
    /// Индекс страницы, на которую переключает нажатие.
    pub goto: Option<usize>,
}

pub struct Page {
    pub name: String,
    /// Ровно `SLOTS` плиток, по сквозному номеру места (`Target::slot`).
    pub tiles: Vec<Tile>,
}

pub struct Layout {
    pub pages: Vec<Page>,
    pub start: usize,
    pub sleep: Option<SleepSpec>,
    /// Оформление — для того, что скрипты рисуют на лету.
    pub theme: Theme,
}

pub struct SleepSpec {
    pub page: usize,
    pub after: Option<Duration>,
    pub brightness: Option<u8>,
    pub respect_inhibitors: bool,
}

/// Картинка, уже вписанная в плитку (по кадрам).
struct Img {
    frames: Vec<(RgbaImage, Duration)>,
    /// В исходнике заметная прозрачность — значок, а не фото (для `recolor = "auto"`).
    icon: bool,
}

/// Как картинка ложится на плитку — общее для картинки плитки и картинок её условий.
#[derive(Clone, Copy)]
struct Placement {
    zoom: f32,
    offset: [f32; 2],
    recolor: Option<Recolor>,
}

impl Placement {
    fn of(tc: &TileConfig) -> Self {
        Self { zoom: tc.zoom.unwrap_or(1.0), offset: tc.offset.unwrap_or([0.0, 0.0]), recolor: tc.recolor }
    }

    /// Перекрашивать ли и как: `Some(true)` — силуэт, `Some(false)` — тона.
    fn recolor_for(&self, image: Option<&Img>) -> Option<bool> {
        match self.recolor? {
            Recolor::Tint => Some(true),
            Recolor::Duotone => Some(false),
            Recolor::Auto => image.map(|i| i.icon),
        }
    }
}

/// Вид плитки, где всё уже известно: картинка вписана, цвета выбраны.
#[derive(Clone)]
struct Style {
    image: Option<Arc<Img>>,
    /// Перекрасить картинку в цвета плитки: `Some(true)` — силуэт, `Some(false)` — тона.
    recolor: Option<bool>,
    icon: Option<String>,
    text: Option<String>,
    size: Option<f32>,
    bg: Rgb<u8>,
    fg: Rgb<u8>,
}

/// Общее для отрисовки любой плитки.
struct Ctx<'a> {
    text: &'a mut TextRenderer,
    font: Option<&'a str>,
    accent: Rgb<u8>,
}

pub struct Widget {
    pub source: Source,
    pub interval: Duration,
    target: Target,
    font: Option<String>,
    accent: Rgb<u8>,
    bar_max: Option<f64>,
    base: Style,
    rules: Vec<(Condition, Style)>,
    /// Что показать, пока нет первого значения (команды отвечают не сразу).
    pub placeholder: Visual,
}

/// Всё, от чего зависит картинка виджета. Не поменялся ключ — нечего перерисовывать.
#[derive(Clone, PartialEq, Eq)]
pub struct WidgetKey {
    rule: Option<usize>,
    text: Option<String>,
    /// Заполнение полосы в тысячных.
    bar: Option<u16>,
}

impl Widget {
    pub fn key(&self, r: &Reading) -> WidgetKey {
        let rule = self.rules.iter().position(|(c, _)| c.matches(r));
        let style = rule.map_or(&self.base, |i| &self.rules[i].1);
        WidgetKey {
            rule,
            text: style.text.as_ref().map(|t| r.fill(t)),
            bar: self.bar_max.and_then(|max| r.number.map(|v| ((v / max).clamp(0.0, 1.0) * 1000.0).round() as u16)),
        }
    }

    pub fn render(&self, key: &WidgetKey, text: &mut TextRenderer) -> Result<Visual> {
        let style = key.rule.map_or(&self.base, |i| &self.rules[i].1);
        let mut ctx = Ctx { text, font: self.font.as_deref(), accent: self.accent };
        let bar = key.bar.map(|b| f32::from(b) / 1000.0);
        compose(style, key.text.as_deref(), bar, self.target, &mut ctx)
    }
}

impl Layout {
    pub fn build(cfg: &Config, text: &mut TextRenderer) -> Result<Self> {
        let index: HashMap<&str, usize> =
            cfg.page.keys().enumerate().map(|(i, name)| (name.as_str(), i)).collect();
        let locale = locale(cfg.locale.as_deref())?;
        let theme = &cfg.theme();
        let mut ctx = Ctx { text, font: theme.font.as_deref(), accent: theme.accent.0 };

        // Пустые места у всех страниц одинаковые — по одной плитке каждого размера.
        let blank = |t: Target| -> Result<Visual> {
            Ok(Visual::Static(media::encode(&media::solid(t.image_size(), theme.background.0))?.into()))
        };
        let (blank_key, blank_side) = (blank(Target::Key(0))?, blank(Target::Side(0))?);

        let mut pages = Vec::with_capacity(cfg.page.len());
        for (name, page_cfg) in &cfg.page {
            let mut tiles: Vec<Tile> = (0..SLOTS)
                .map(|slot| {
                    let visual = match Target::from_slot(slot) {
                        Target::Key(_) => blank_key.clone(),
                        Target::Side(_) => blank_side.clone(),
                    };
                    Tile { content: Content::Static(visual), command: None, goto: None }
                })
                .collect();

            for (target, tc) in Config::tiles(page_cfg) {
                let at = format!("[{name}] {target:?}");
                let content = match tc.widget {
                    None => {
                        let style = style(tc, target, theme, None, &at);
                        Content::Static(compose(&style, style.text.as_deref(), None, target, &mut ctx)?)
                    }
                    Some(kind) => Content::Widget(Box::new(widget(tc, kind, target, theme, locale, &at, &mut ctx)?)),
                };
                tiles[target.slot()] = Tile { content, command: tc.command.clone(), goto: tc.page.as_deref().map(|p| index[p]) };
            }
            for span in &page_cfg.span {
                let goto = span.page.as_deref().map(|p| index[p]);
                for (target, visual) in render_span(span, theme, &mut ctx)? {
                    tiles[target.slot()] = Tile { content: Content::Static(visual), command: span.command.clone(), goto };
                }
            }
            pages.push(Page { name: name.clone(), tiles });
        }

        let sleep = cfg.sleep.as_ref().map(|s| SleepSpec {
            page: index[s.page.as_str()],
            after: s.after.map(Duration::from_secs_f64),
            brightness: s.brightness,
            respect_inhibitors: s.respect_inhibitors,
        });
        Ok(Self { pages, start: index[cfg.start_page.as_str()], sleep, theme: theme.clone() })
    }

    /// Плитка, которую скрипт поставил на место (`set`): обычная, без виджета.
    pub fn render_tile(&self, tc: &TileConfig, target: Target, text: &mut TextRenderer) -> Result<Visual> {
        let mut ctx = Ctx { text, font: self.theme.font.as_deref(), accent: self.theme.accent.0 };
        let style = style(tc, target, &self.theme, None, "скрипт");
        compose(&style, style.text.as_deref(), None, target, &mut ctx)
    }

    /// Растяжка, которую нарисовал скрипт (`span`).
    pub fn render_span(&self, span: &SpanConfig, text: &mut TextRenderer) -> Result<Vec<(Target, Visual)>> {
        let mut ctx = Ctx { text, font: self.theme.font.as_deref(), accent: self.theme.accent.0 };
        render_span(span, &self.theme, &mut ctx)
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.pages.iter().position(|p| p.name == name)
    }
}

fn widget(tc: &TileConfig, kind: WidgetKind, target: Target, theme: &Theme, locale: Locale, at: &str, ctx: &mut Ctx) -> Result<Widget> {
    let (source, interval, default_text) = match kind {
        WidgetKind::Clock => (Source::Clock { format: tc.format.clone().unwrap_or_else(|| "%H:%M".into()), locale }, 1.0, "{value}"),
        WidgetKind::Cpu => (Source::Cpu, 1.0, "CPU\n{value}%"),
        WidgetKind::Ram => (Source::Ram, 2.0, "RAM\n{value}%"),
        WidgetKind::Temp => (Source::Temp { sensor: tc.sensor.clone() }, 2.0, "{value}°"),
        WidgetKind::Gpu => (Source::Gpu, 1.0, "GPU\n{value}%"),
        WidgetKind::Command => (
            Source::Command { run: tc.run.clone().expect("проверено в config"), timeout: COMMAND_TIMEOUT },
            5.0,
            "{value}",
        ),
    };
    let base = style(tc, target, theme, Some(default_text), at);
    let rules = tc
        .when
        .iter()
        .enumerate()
        .map(|(i, rule)| (condition(rule), override_style(&base, rule, target, Placement::of(tc), &format!("{at} when #{}", i + 1))))
        .collect();
    let placeholder_text = base.text.as_ref().map(|t| Reading::placeholder().fill(t));
    let placeholder = compose(&base, placeholder_text.as_deref(), None, target, ctx)?;
    Ok(Widget {
        source,
        interval: Duration::from_secs_f64(tc.interval.unwrap_or(interval)),
        target,
        font: theme.font.clone(),
        accent: theme.accent.0,
        bar_max: tc.bar.then(|| tc.max.unwrap_or(100.0)),
        base,
        rules,
        placeholder,
    })
}

fn condition(rule: &RuleConfig) -> Condition {
    Condition {
        from: rule.from.map(|t| t.value),
        to: rule.to.map(|t| t.value),
        equals: rule.equals.as_ref().map(|l| l.0.clone()),
    }
}

/// Пустой текст (`text = ""`) — значит «без текста».
fn non_empty(t: &Option<String>) -> Option<Option<String>> {
    t.as_ref().map(|t| (!t.is_empty()).then(|| t.clone()))
}

fn style(tc: &TileConfig, target: Target, theme: &Theme, default_text: Option<&str>, at: &str) -> Style {
    let place = Placement::of(tc);
    let image = tc.image.as_ref().and_then(|p| load_image(p, target, place, at));
    Style {
        recolor: place.recolor_for(image.as_deref()),
        image,
        icon: non_empty(&tc.icon).flatten(),
        text: non_empty(&tc.text).unwrap_or_else(|| default_text.map(String::from)),
        size: tc.size,
        bg: tc.background.unwrap_or(theme.background).0,
        fg: tc.foreground.unwrap_or(theme.foreground).0,
    }
}

fn override_style(base: &Style, rule: &RuleConfig, target: Target, place: Placement, at: &str) -> Style {
    let image = match &rule.image {
        Some(p) => load_image(p, target, place, at),
        None => base.image.clone(),
    };
    Style {
        recolor: place.recolor_for(image.as_deref()),
        image,
        icon: non_empty(&rule.icon).unwrap_or_else(|| base.icon.clone()),
        text: non_empty(&rule.text).unwrap_or_else(|| base.text.clone()),
        size: rule.size.or(base.size),
        bg: rule.background.map_or(base.bg, |c| c.0),
        fg: rule.foreground.map_or(base.fg, |c| c.0),
    }
}

/// Кадры картинки, уже вписанные в плитку. Ошибка — не повод ронять весь конфиг.
fn load_image(path: &std::path::Path, target: Target, place: Placement, at: &str) -> Option<Arc<Img>> {
    match media::decode_shared(path) {
        Ok(frames) => {
            let size = target.image_size();
            // Значок или фото — по исходнику: поля от уменьшения не в счёт.
            let icon = frames.first().is_some_and(|(img, _)| media::looks_like_icon(img));
            let frames = frames.iter().map(|(img, d)| (media::place(img, size, place.zoom, place.offset), *d)).collect();
            Some(Arc::new(Img { frames, icon }))
        }
        Err(e) => {
            eprintln!("{at}: не удалось загрузить {}: {e:#}", path.display());
            None
        }
    }
}

/// Локаль для часов: из конфига, иначе из окружения, иначе POSIX.
fn locale(configured: Option<&str>) -> Result<Locale> {
    let clean = |s: &str| s.split(['.', '@']).next().unwrap_or("").to_string();
    if let Some(name) = configured {
        return Locale::from_str(&clean(name)).map_err(|_| anyhow::anyhow!("locale = «{name}»: такой локали нет"));
    }
    let env = ["LC_ALL", "LC_TIME", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()));
    Ok(env.and_then(|e| Locale::from_str(&clean(&e)).ok()).unwrap_or(Locale::POSIX))
}

/// Собирает плитку: фон, картинка (или её кадры), текст или подпись, полоса.
fn compose(style: &Style, text: Option<&str>, bar: Option<f32>, target: Target, ctx: &mut Ctx) -> Result<Visual> {
    let size = target.image_size();
    let draw = |img: Option<&RgbaImage>, ctx: &mut Ctx| -> Result<Vec<u8>> {
        let mut canvas = media::solid(size, style.bg);
        let bottom = if bar.is_some() { size - BAR_ZONE } else { size };
        let text_style = TextStyle { color: style.fg, font: ctx.font, size: style.size };
        match (img, style.icon.as_deref(), text) {
            (Some(img), _, caption) => {
                match style.recolor {
                    Some(tint) => media::overlay(&mut canvas, &media::recolor(img, tint, style.bg, style.fg)),
                    None => media::overlay(&mut canvas, img),
                }
                if let Some(caption) = caption {
                    draw_caption(&mut canvas, bottom, caption, &text_style, style.bg, ctx.text);
                }
            }
            (None, Some(icon), caption) => {
                // Значок занимает всё, что выше подписи; подпись — та же, что под картинкой.
                let caption_h = if caption.is_some() { size * 26 / 100 } else { 0 };
                let rect = Rect { x: TEXT_PADDING, y: TEXT_PADDING, w: size - 2 * TEXT_PADDING, h: bottom - caption_h - 2 * TEXT_PADDING };
                let icon_style = TextStyle { size: None, ..text_style };
                ctx.text.draw(&mut canvas, rect, icon, &icon_style, MAX_ICON_SIZE);
                if let Some(caption) = caption {
                    draw_caption(&mut canvas, bottom, caption, &text_style, style.bg, ctx.text);
                }
            }
            (None, None, Some(t)) => {
                let rect = Rect { x: TEXT_PADDING, y: TEXT_PADDING, w: size - 2 * TEXT_PADDING, h: bottom - 2 * TEXT_PADDING };
                ctx.text.draw(&mut canvas, rect, t, &text_style, MAX_TEXT_SIZE);
            }
            (None, None, None) => {}
        }
        if let Some(fill) = bar {
            draw_bar(&mut canvas, fill, style.fg, ctx.accent);
        }
        media::encode(&canvas)
    };

    let frames = match style.image.as_ref().map(|i| &i.frames) {
        Some(frames) if frames.len() > 1 => frames,
        Some(frames) => return Ok(Visual::Static(draw(frames.first().map(|(img, _)| img), ctx)?.into())),
        None => return Ok(Visual::Static(draw(None, ctx)?.into())),
    };
    let frames = frames
        .iter()
        .map(|(img, delay)| Ok(Frame { jpeg: draw(Some(img), ctx)?, delay: *delay }))
        .collect::<Result<Vec<_>>>()?;
    let mut frames = media::merge_repeats(frames, true);
    if frames.len() == 1 {
        return Ok(Visual::Static(frames.remove(0).jpeg.into()));
    }
    Ok(Visual::Animated(frames.into()))
}

/// Растяжка: каждое место получает свою часть каждого кадра, шрифт у всех один —
/// самый крупный, при котором влезает любая часть любого кадра.
fn render_span(span: &SpanConfig, theme: &Theme, ctx: &mut Ctx) -> Result<Vec<(Target, Visual)>> {
    let targets = span.targets();
    let parts = span.parts();
    let delays = span.frame_delays();
    let bg = span.background.unwrap_or(theme.background).0;
    let fg = span.foreground.unwrap_or(theme.foreground).0;

    let rect_for = |t: Target| {
        let size = t.image_size();
        Rect { x: TEXT_PADDING, y: TEXT_PADDING, w: size - 2 * TEXT_PADDING, h: size - 2 * TEXT_PADDING }
    };
    let size = match span.size {
        Some(size) => size,
        None => {
            let style = TextStyle { color: fg, font: ctx.font, size: None };
            let mut best = MAX_SPAN_SIZE;
            for frame in &parts {
                for (part, &t) in frame.iter().zip(&targets) {
                    best = best.min(ctx.text.fit_size(part, rect_for(t), &style, MAX_SPAN_SIZE));
                }
            }
            best
        }
    };
    let style = TextStyle { color: fg, font: ctx.font, size: Some(size) };

    targets
        .iter()
        .enumerate()
        .map(|(i, &t)| {
            let frames = parts
                .iter()
                .zip(&delays)
                .map(|(frame, &delay)| {
                    let mut canvas = media::solid(t.image_size(), bg);
                    ctx.text.draw(&mut canvas, rect_for(t), &frame[i], &style, size);
                    Ok(Frame { jpeg: media::encode(&canvas)?, delay: Duration::from_secs_f64(delay) })
                })
                .collect::<Result<Vec<_>>>()?;
            // Без склейки через «шов»: части должны меняться одновременно на всех местах.
            let mut frames = media::merge_repeats(frames, false);
            let visual = if frames.len() == 1 {
                Visual::Static(frames.remove(0).jpeg.into())
            } else {
                Visual::Animated(frames.into())
            };
            Ok((t, visual))
        })
        .collect()
}

/// Подпись поверх нижней части картинки, на полупрозрачной плашке цвета фона.
fn draw_caption(canvas: &mut RgbImage, bottom: u32, caption: &str, style: &TextStyle, bg: Rgb<u8>, text: &mut TextRenderer) {
    let size = canvas.width();
    let bar = size * 26 / 100;
    media::shade_rect(canvas, 0, bottom - bar, size, bar, bg, 190);
    let rect = Rect { x: 2, y: bottom - bar + 1, w: size - 4, h: bar - 2 };
    let style = TextStyle { size: style.size.map(|s| s.min(MAX_CAPTION_SIZE)), ..*style };
    text.draw(canvas, rect, caption, &style, MAX_CAPTION_SIZE);
}

/// Полоса внизу: дорожка цветом текста, заполнение — акцентом.
fn draw_bar(canvas: &mut RgbImage, fill: f32, fg: Rgb<u8>, accent: Rgb<u8>) {
    let size = canvas.width();
    let (x, y, w, h) = (6, size - BAR_ZONE + 3, size - 12, 5);
    media::shade_rect(canvas, x, y, w, h, fg, 60);
    let filled = (w as f32 * fill).round() as u32;
    media::shade_rect(canvas, x, y, filled, h, accent, 255);
}

/// Как превью получает вывод виджетов-команд: `None` — не запускать, показать заглушку.
pub type CommandRunner<'a> = dyn FnMut(&str, Duration) -> Option<Result<String, String>> + 'a;

/// Что сейчас было бы на каждом месте каждой страницы: виджеты — с настоящими значениями,
/// команды — через `commands`. Для `voidpanel preview` и редактора.
pub fn preview(
    layout: &Layout,
    sensors: &mut crate::widgets::Sensors,
    text: &mut TextRenderer,
    commands: &mut CommandRunner,
) -> Result<Vec<Vec<Visual>>> {
    layout
        .pages
        .iter()
        .map(|page| {
            page.tiles
                .iter()
                .map(|tile| match &tile.content {
                    Content::Static(v) => Ok(v.clone()),
                    Content::Widget(w) => match &w.source {
                        Source::Command { run, timeout } => match commands(run, *timeout) {
                            Some(result) => w.render(&w.key(&crate::widgets::command_reading(result)), text),
                            None => Ok(w.placeholder.clone()),
                        },
                        source => w.render(&w.key(&sensors.read(source)), text),
                    },
                })
                .collect()
        })
        .collect()
}

/// Кадр в том виде, как его увидит человек (поворот под матрицу отменён).
pub fn decode_preview(jpeg: &[u8]) -> Result<RgbImage> {
    let img = image::load_from_memory(jpeg).context("не удалось декодировать кадр")?.into_rgb8();
    Ok(image::imageops::rotate90(&img))
}
