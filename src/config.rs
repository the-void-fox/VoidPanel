//! Конфиг (TOML). Пример с пояснениями — `config.example.toml`.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use image::Rgb;
use serde::{Deserialize, Serialize};

use crate::panel::{KEY_COUNT, SIDE_TILES, Target};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Яркость 0..=100.
    #[serde(default = "default_brightness")]
    pub brightness: u8,
    /// Страница при запуске.
    #[serde(default = "default_start_page")]
    pub start_page: String,
    /// Локаль для названий дней и месяцев в часах (`ru_RU`, `pl_PL`…);
    /// по умолчанию — из LC_ALL / LC_TIME / LANG.
    pub locale: Option<String>,
    /// Скрипты на Rhai (`scripts = ["scripts/cat.rhai"]`): отвечают на нажатия и таймеры,
    /// меняют вид кнопок. Пути — как у картинок.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<PathBuf>,
    /// Оформление. Нет в своём конфиге — берётся из системного (тема bash-theme в NixOS).
    pub theme: Option<Theme>,
    /// Режим сна: своя страница по бездействию или по команде.
    pub sleep: Option<SleepConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub page: BTreeMap<String, PageConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SleepConfig {
    /// Страница, которую показывать во сне.
    pub page: String,
    /// Заснуть через столько секунд без нажатий; без него — только по команде.
    pub after: Option<f64>,
    /// Яркость во сне; без неё — обычная.
    pub brightness: Option<u8>,
    /// Не засыпать, пока приложения запрещают бездействие (видео, звонок).
    #[serde(default, skip_serializing_if = "is_false")]
    pub respect_inhibitors: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Theme {
    pub background: Color,
    pub foreground: Color,
    /// Цвет полос у виджетов (`bar = true`).
    pub accent: Color,
    /// Семейство шрифта; по умолчанию — системный sans-serif.
    pub font: Option<String>,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            background: Color(Rgb([0, 0, 0])),
            foreground: Color(Rgb([255, 255, 255])),
            accent: Color(Rgb([0x89, 0xb4, 0xfa])),
            font: None,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PageConfig {
    /// Кнопки по номеру 0..15: `[page.main.key.0]`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub key: BTreeMap<String, TileConfig>,
    /// Плитки экранчика 0..3: `[page.main.side.0]`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub side: BTreeMap<String, TileConfig>,
    /// Текст, растянутый на несколько мест: `[[page.main.span]]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub span: Vec<SpanConfig>,
}

/// Текст на несколько кнопок: части через пробел — по местам, шрифт у всех общий.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpanConfig {
    /// Кнопки слева направо (или в любом нужном порядке).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<u8>,
    /// Или плитки экранчика.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub side: Vec<u8>,
    /// Один текст или кадры анимации.
    pub text: OneOrMany<String>,
    /// Сколько секунд показывать кадр: одно число на все или по числу на кадр.
    pub delays: Option<OneOrMany<f64>>,
    pub size: Option<f32>,
    pub background: Option<Color>,
    pub foreground: Option<Color>,
    pub command: Option<String>,
    pub page: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T: Clone> OneOrMany<T> {
    pub fn to_vec(&self) -> Vec<T> {
        match self {
            OneOrMany::One(v) => vec![v.clone()],
            OneOrMany::Many(v) => v.clone(),
        }
    }
}

impl SpanConfig {
    /// Новая растяжка по кнопкам — с текстом-заготовкой.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn new_keys(keys: Vec<u8>) -> Self {
        Self::blank(keys, Vec::new())
    }

    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn new_side(side: Vec<u8>) -> Self {
        Self::blank(Vec::new(), side)
    }

    fn blank(keys: Vec<u8>, side: Vec<u8>) -> Self {
        let parts = keys.len().max(side.len()).max(1);
        Self {
            keys,
            side,
            text: OneOrMany::One(vec!["текст"; parts].join(" ")),
            delays: None,
            size: None,
            background: None,
            foreground: None,
            command: None,
            page: None,
        }
    }

    pub fn targets(&self) -> Vec<Target> {
        let keys = self.keys.iter().map(|&k| Target::Key(k));
        keys.chain(self.side.iter().map(|&t| Target::Side(t))).collect()
    }

    /// Кадры, разбитые на части по местам: `parts[кадр][место]`.
    pub fn parts(&self) -> Vec<Vec<String>> {
        self.text.to_vec().iter().map(|f| f.split_whitespace().map(String::from).collect()).collect()
    }

    /// Задержка каждого кадра.
    pub fn frame_delays(&self) -> Vec<f64> {
        let frames = self.text.to_vec().len();
        match &self.delays {
            None => vec![0.5; frames],
            Some(OneOrMany::One(d)) => vec![*d; frames],
            Some(OneOrMany::Many(v)) => v.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TileConfig {
    /// PNG / JPEG / GIF / WebP. `~/` и относительные пути (от папки конфига) разрешены.
    pub image: Option<PathBuf>,
    /// Масштаб картинки: 1 — заполнить плитку (лишнее обрезается по краям),
    /// меньше — видно больше картинки, по краям фон; больше — крупнее.
    pub zoom: Option<f32>,
    /// Сдвиг картинки в пикселях плитки: `[вправо, вниз]`.
    pub offset: Option<[f32; 2]>,
    /// Перекрасить картинку в цвета плитки — чтобы всё было в одном стиле.
    pub recolor: Option<Recolor>,
    /// Значок: эмодзи или символ, рисуется крупно, как картинка.
    pub icon: Option<String>,
    /// Текст. Вместе с картинкой или значком — подпись внизу.
    pub text: Option<String>,
    /// Размер шрифта в пикселях; по умолчанию — самый крупный, который влезает.
    pub size: Option<f32>,
    pub background: Option<Color>,
    pub foreground: Option<Color>,
    /// Команда для `sh -c` по нажатию.
    pub command: Option<String>,
    /// Перейти на страницу по нажатию.
    pub page: Option<String>,

    /// Живое значение на плитке; подставляется в `text` как `{value}`.
    pub widget: Option<WidgetKind>,
    /// Для `widget = "command"`: команда, чей вывод показывать.
    pub run: Option<String>,
    /// Для `widget = "clock"`: формат strftime, по умолчанию `%H:%M`.
    pub format: Option<String>,
    /// Для `widget = "temp"`: датчик hwmon (`amdgpu`, `nvme`, `amdgpu/junction`…).
    pub sensor: Option<String>,
    /// Как часто обновлять, в секундах.
    pub interval: Option<f64>,
    /// Полоса внизу плитки: значение от 0 до `max`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub bar: bool,
    /// Верх шкалы для полосы, по умолчанию 100.
    pub max: Option<f64>,
    /// Условия: первое подошедшее подменяет вид плитки.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<RuleConfig>,
}

/// Как перекрашивать картинку в цвета плитки.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Recolor {
    /// С прозрачностью (значок) — силуэт, без неё (фото) — тона.
    Auto,
    /// Силуэт цветом текста; прозрачность сохраняется.
    Tint,
    /// Тёмное — цветом фона, светлое — цветом текста (на светлой теме наоборот).
    Duotone,
}

impl TileConfig {
    /// Плитка без единой настройки — её можно не хранить. Масштаб, сдвиг и перекраска
    /// без картинки ничего не значат и не считаются.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.image.is_none()
            && self.icon.is_none()
            && self.text.is_none()
            && self.size.is_none()
            && self.background.is_none()
            && self.foreground.is_none()
            && self.command.is_none()
            && self.page.is_none()
            && self.widget.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WidgetKind {
    Clock,
    Cpu,
    Ram,
    Temp,
    Gpu,
    Command,
}

/// Правило `[[page.X.key.N.when]]`: условие + чем заменить вид плитки.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleConfig {
    /// Значение ≥ from.
    pub from: Option<Threshold>,
    /// Значение < to. Если from > to — диапазон «через ноль» (22:00 → 06:00).
    pub to: Option<Threshold>,
    /// Текст (или число) равен.
    pub equals: Option<Literal>,
    pub image: Option<PathBuf>,
    pub icon: Option<String>,
    pub text: Option<String>,
    pub size: Option<f32>,
    pub background: Option<Color>,
    pub foreground: Option<Color>,
}

/// Порог: число или время `"HH:MM"` (тогда это минуты с полуночи).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "ThresholdRepr", into = "ThresholdRepr")]
pub struct Threshold {
    pub value: f64,
    pub is_time: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub enum ThresholdRepr {
    Int(i64),
    Num(f64),
    Text(String),
}

impl From<Threshold> for ThresholdRepr {
    fn from(t: Threshold) -> Self {
        if t.is_time {
            let m = t.value.round() as i64;
            ThresholdRepr::Text(format!("{:02}:{:02}", m / 60, m % 60))
        } else if t.value.fract() == 0.0 && t.value.abs() < 1e15 {
            ThresholdRepr::Int(t.value as i64)
        } else {
            ThresholdRepr::Num(t.value)
        }
    }
}

impl Threshold {
    /// Разбор того, что человек ввёл в поле: число или ЧЧ:ММ.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if let Ok(v) = s.replace(',', ".").parse::<f64>() {
            return Ok(Self { value: v, is_time: false });
        }
        ThresholdRepr::Text(s.to_string()).try_into()
    }

    /// Как показать в поле ввода.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn display(&self) -> String {
        match ThresholdRepr::from(*self) {
            ThresholdRepr::Text(t) => t,
            ThresholdRepr::Int(i) => i.to_string(),
            ThresholdRepr::Num(v) => v.to_string(),
        }
    }
}

impl TryFrom<ThresholdRepr> for Threshold {
    type Error = String;

    fn try_from(r: ThresholdRepr) -> Result<Self, String> {
        match r {
            ThresholdRepr::Int(i) => Ok(Self { value: i as f64, is_time: false }),
            ThresholdRepr::Num(v) => Ok(Self { value: v, is_time: false }),
            ThresholdRepr::Text(t) => {
                let bad = || format!("«{t}»: ожидается число или время ЧЧ:ММ");
                let (h, m) = t.split_once(':').ok_or_else(bad)?;
                let (h, m): (u32, u32) = (h.trim().parse().map_err(|_| bad())?, m.trim().parse().map_err(|_| bad())?);
                if h > 24 || m > 59 {
                    return Err(bad());
                }
                Ok(Self { value: f64::from(h * 60 + m), is_time: true })
            }
        }
    }
}

/// Значение для `equals`: строка, число или true/false — сравнивается как текст.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(from = "LiteralRepr", into = "String")]
pub struct Literal(pub String);

impl From<Literal> for String {
    fn from(l: Literal) -> String {
        l.0
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LiteralRepr {
    Text(String),
    Int(i64),
    Num(f64),
    Bool(bool),
}

impl From<LiteralRepr> for Literal {
    fn from(r: LiteralRepr) -> Self {
        Literal(match r {
            LiteralRepr::Text(t) => t,
            LiteralRepr::Int(i) => i.to_string(),
            LiteralRepr::Num(v) => v.to_string(),
            LiteralRepr::Bool(b) => b.to_string(),
        })
    }
}

/// Цвет `#rrggbb` или `#rgb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color(pub Rgb<u8>);

impl From<Color> for String {
    fn from(c: Color) -> String {
        let [r, g, b] = c.0.0;
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let hex = s.strip_prefix('#').unwrap_or(&s);
        let digits: Vec<u8> = hex
            .chars()
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect::<Option<_>>()
            .ok_or_else(|| format!("цвет «{s}»: ожидается #rrggbb или #rgb"))?;
        let rgb = match digits.as_slice() {
            [r, g, b] => [r * 17, g * 17, b * 17],
            [r1, r2, g1, g2, b1, b2] => [r1 * 16 + r2, g1 * 16 + g2, b1 * 16 + b2],
            _ => return Err(format!("цвет «{s}»: ожидается #rrggbb или #rgb")),
        };
        Ok(Color(Rgb(rgb)))
    }
}

/// Больше — картинка размером в десятки плиток, это уже ошибка.
pub const MAX_ZOOM: f32 = 20.0;

/// Не больше нуля — или вовсе не число (NaN тоже не годится в секунды).
fn not_positive(x: f64) -> bool {
    x.is_nan() || x <= 0.0
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn default_brightness() -> u8 {
    80
}

fn default_start_page() -> String {
    "main".into()
}

impl Config {
    /// Читает и проверяет файл. Относительные пути картинок становятся абсолютными.
    pub fn load(path: &Path) -> Result<Self> {
        let mut cfg = Self::read(path)?;
        cfg.validate(path.parent().unwrap_or(Path::new(".")))?;
        Ok(cfg)
    }

    /// Только читает файл, без проверки (для редактора: показать даже неполный конфиг).
    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("не удалось прочитать конфиг {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("ошибка в конфиге {}", path.display()))
    }

    /// Копия, прошедшая проверку, — или текст ошибки (для редактора).
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn validated(&self, base: &Path) -> Result<Self> {
        let mut cfg = self.clone();
        cfg.validate(base)?;
        Ok(cfg)
    }

    /// Оформление с умолчаниями, если раздела `[theme]` нет.
    pub fn theme(&self) -> Theme {
        self.theme.clone().unwrap_or_default()
    }

    /// TOML для записи на диск. Списки — в одну строку (`keys = [5, 6, 7]`): так файл
    /// короче и его удобно читать глазами.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }

    fn validate(&mut self, base: &Path) -> Result<()> {
        if self.page.is_empty() {
            bail!("в конфиге нет ни одной страницы — добавь хотя бы [page.{}.key.0]", self.start_page);
        }
        if !self.page.contains_key(&self.start_page) {
            bail!("start_page = «{}», но такой страницы нет", self.start_page);
        }
        let names: Vec<String> = self.page.keys().cloned().collect();
        for script in &mut self.scripts {
            *script = resolve(base, script);
        }
        if let Some(sleep) = &self.sleep {
            if !names.contains(&sleep.page) {
                bail!("[sleep] page = «{}», но такой страницы нет", sleep.page);
            }
            if sleep.after.is_some_and(not_positive) {
                bail!("[sleep] after должен быть больше нуля");
            }
        }
        for (name, page) in &mut self.page {
            let mut taken = HashSet::new();
            for (index, tile) in &mut page.key {
                let t = tile_target(name, "key", index)?;
                taken.insert(t);
                check_tile(t, tile, &names, base).context(Place::Tile { page: name.clone(), target: t })?;
            }
            for (index, tile) in &mut page.side {
                let t = tile_target(name, "side", index)?;
                taken.insert(t);
                check_tile(t, tile, &names, base).context(Place::Tile { page: name.clone(), target: t })?;
            }
            for (i, span) in page.span.iter().enumerate() {
                check_span(span, &mut taken, &names).context(Place::Span { page: name.clone(), index: i })?;
            }
        }
        Ok(())
    }

    /// Плитки страницы с их местами.
    pub fn tiles(page: &PageConfig) -> impl Iterator<Item = (Target, &TileConfig)> {
        let parse = |s: &String| s.parse::<u8>().expect("проверено в validate");
        page.key
            .iter()
            .map(move |(i, t)| (Target::Key(parse(i)), t))
            .chain(page.side.iter().map(move |(i, t)| (Target::Side(parse(i)), t)))
    }
}

/// Где в конфиге ошибка — редактор по ней подсвечивает плитку или растяжку.
/// Достаётся из ошибки проверки через `downcast_ref::<Place>()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Tile { page: String, target: Target },
    Span { page: String, index: usize },
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Place::Tile { page, target: Target::Key(i) } => write!(f, "[page.{page}.key.{i}]"),
            Place::Tile { page, target: Target::Side(i) } => write!(f, "[page.{page}.side.{i}]"),
            Place::Span { page, index } => write!(f, "[[page.{page}.span]] #{}", index + 1),
        }
    }
}

fn check_span(span: &SpanConfig, taken: &mut HashSet<Target>, pages: &[String]) -> Result<()> {
    span.check_shape()?;
    if !span.side.is_empty() && (span.command.is_some() || span.page.is_some()) {
        bail!("экранчик не нажимается, command/page там не сработают");
    }
    for t in span.targets() {
        if !taken.insert(t) {
            bail!("место «{t}» уже занято другой плиткой");
        }
    }
    if let Some(target) = &span.page
        && !pages.contains(target)
    {
        bail!("page = «{target}», но такой страницы нет");
    }
    Ok(())
}

impl SpanConfig {
    /// Растяжка сама по себе правильная: места есть на панели и не повторяются, частей
    /// в каждом кадре столько же, сколько мест, задержки сходятся с кадрами.
    /// (Скрипты собирают растяжки на лету — проверка та же, что для конфига.)
    pub fn check_shape(&self) -> Result<()> {
        if self.keys.is_empty() == self.side.is_empty() {
            bail!("укажи либо keys = [...], либо side = [...]");
        }
        let mut seen = HashSet::new();
        for t in self.targets() {
            let ok = match t {
                Target::Key(k) => k < KEY_COUNT,
                Target::Side(s) => s < SIDE_TILES,
            };
            if !ok {
                bail!("места «{t}» нет на панели");
            }
            if !seen.insert(t) {
                bail!("место «{t}» указано дважды");
            }
        }
        let places = self.targets().len();
        for (f, parts) in self.parts().iter().enumerate() {
            if parts.len() != places {
                bail!("в кадре {} частей через пробел {}, а мест {places} — должно совпадать", f + 1, parts.len());
            }
        }
        let frames = self.text.to_vec().len();
        let delays = self.frame_delays();
        if delays.len() != frames {
            bail!("кадров {frames}, а задержек {}", delays.len());
        }
        if delays.iter().copied().any(not_positive) {
            bail!("задержки должны быть больше нуля");
        }
        Ok(())
    }
}

fn tile_target(page: &str, kind: &str, index: &str) -> Result<Target> {
    let (max, make): (u8, fn(u8) -> Target) = match kind {
        "key" => (KEY_COUNT, Target::Key),
        _ => (SIDE_TILES, Target::Side),
    };
    match index.parse::<u8>() {
        // «05» и «5» указывали бы на одну кнопку — принимаем только каноничную запись.
        Ok(i) if i < max && i.to_string() == index => Ok(make(i)),
        _ => bail!("[page.{page}.{kind}.{index}]: номер должен быть от 0 до {}", max - 1),
    }
}

fn check_tile(t: Target, tile: &mut TileConfig, pages: &[String], base: &Path) -> Result<()> {
    if matches!(t, Target::Side(_)) && (tile.command.is_some() || tile.page.is_some()) {
        bail!("экранчик не нажимается, command/page там не сработают");
    }
    if let Some(target) = &tile.page
        && !pages.contains(target)
    {
        bail!("page = «{target}», но такой страницы нет");
    }
    if let Some(img) = &mut tile.image {
        *img = resolve(base, img);
    }
    if tile.zoom.is_some_and(|z| not_positive(f64::from(z)) || z > MAX_ZOOM) {
        bail!("zoom должен быть больше 0 и не больше {MAX_ZOOM}");
    }
    if tile.offset.is_some_and(|o| o.iter().any(|v| !v.is_finite())) {
        bail!("offset — два числа: [вправо, вниз]");
    }
    check_widget(tile).map_err(anyhow::Error::msg)?;
    for rule in &mut tile.when {
        if let Some(img) = &mut rule.image {
            *img = resolve(base, img);
        }
    }
    Ok(())
}

/// Поля виджета не должны встречаться там, где они ничего не делают.
fn check_widget(tile: &TileConfig) -> Result<(), String> {
    let kind = tile.widget;
    let only = |field: &str, present: bool, needed: WidgetKind| {
        if present && kind != Some(needed) {
            Err(format!("{field} работает только с widget = \"{}\"", format!("{needed:?}").to_lowercase()))
        } else {
            Ok(())
        }
    };
    only("run", tile.run.is_some(), WidgetKind::Command)?;
    only("format", tile.format.is_some(), WidgetKind::Clock)?;
    only("sensor", tile.sensor.is_some(), WidgetKind::Temp)?;
    if kind.is_none() {
        let stray = [("interval", tile.interval.is_some()), ("bar", tile.bar), ("max", tile.max.is_some()), ("when", !tile.when.is_empty())];
        if let Some((field, _)) = stray.iter().find(|(_, present)| *present) {
            return Err(format!("{field} работает только вместе с widget"));
        }
        return Ok(());
    }
    if kind == Some(WidgetKind::Command) && tile.run.is_none() {
        return Err("widget = \"command\" требует run = \"команда\"".into());
    }
    if tile.interval.is_some_and(not_positive) {
        return Err("interval должен быть больше нуля".into());
    }
    for (i, rule) in tile.when.iter().enumerate() {
        let time = [rule.from, rule.to].iter().flatten().any(|t| t.is_time);
        if time && kind != Some(WidgetKind::Clock) {
            return Err(format!("when #{}: время ЧЧ:ММ имеет смысл только у widget = \"clock\"", i + 1));
        }
    }
    Ok(())
}

/// `~/x` → `$HOME/x`, относительный путь → от папки конфига.
pub fn resolve(base: &Path, p: &Path) -> PathBuf {
    if let Ok(rest) = p.strip_prefix("~")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    base.join(p)
}

/// Откуда демон и редактор берут конфиг.
#[derive(Debug, Clone)]
pub enum ConfigSource {
    /// Ровно этот файл (`--config`).
    File(PathBuf),
    /// Свой файл (`~/.config/voidpanel/config.toml`, его пишет редактор), а если его нет —
    /// системный (`/etc/xdg/voidpanel/config.toml`, его кладёт NixOS-модуль). Если в своём
    /// нет `[theme]`, оформление берётся из системного — так тема bash-theme продолжает работать.
    Layered { user: PathBuf, system: Option<PathBuf> },
}

impl ConfigSource {
    pub fn new(explicit: Option<PathBuf>) -> Self {
        if let Some(path) = explicit {
            return ConfigSource::File(path);
        }
        let file = |dir: PathBuf| dir.join("voidpanel").join("config.toml");
        let user = file(
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
                .unwrap_or_else(|| PathBuf::from(".")),
        );
        let dirs = std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into());
        let system = dirs.split(':').filter(|d| !d.is_empty()).map(|d| file(PathBuf::from(d))).find(|p| p.exists());
        ConfigSource::Layered { user, system }
    }

    /// Файл, из которого сейчас берутся страницы.
    pub fn main_path(&self) -> &Path {
        match self {
            ConfigSource::File(p) => p,
            ConfigSource::Layered { user, system } => match system {
                Some(sys) if !user.exists() => sys,
                _ => user,
            },
        }
    }

    /// Куда сохраняет редактор.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn user_path(&self) -> &Path {
        match self {
            ConfigSource::File(p) => p,
            ConfigSource::Layered { user, .. } => user,
        }
    }

    /// Системный конфиг, если он есть и редактор пишет в другой файл.
    pub fn system_path(&self) -> Option<&Path> {
        match self {
            ConfigSource::Layered { system: Some(sys), .. } => Some(sys),
            _ => None,
        }
    }

    /// За какими файлами следить, чтобы заметить правку.
    pub fn watched(&self) -> Vec<PathBuf> {
        match self {
            ConfigSource::File(p) => vec![p.clone()],
            ConfigSource::Layered { user, system } => std::iter::once(user.clone()).chain(system.clone()).collect(),
        }
    }

    /// Проверенный конфиг с учётом наследования темы.
    pub fn load(&self) -> Result<Config> {
        let path = self.main_path();
        let mut cfg = Config::load(path)?;
        if cfg.theme.is_none() {
            cfg.theme = self.system_theme(path);
        }
        Ok(cfg)
    }

    /// Тема из системного конфига, если основной — другой файл.
    pub fn system_theme(&self, main: &Path) -> Option<Theme> {
        let sys = self.system_path().filter(|s| *s != main)?;
        Config::read(sys).ok()?.theme
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Запись не теряет данных: прочитали → записали → прочитали → записали — то же самое.
    #[test]
    fn example_config_round_trips() {
        let first: Config = toml::from_str(include_str!("../config.example.toml")).unwrap();
        let text = first.to_toml().unwrap();
        let second: Config = toml::from_str(&text).unwrap();
        assert_eq!(text, second.to_toml().unwrap());
        assert!(second.validated(Path::new("/")).is_ok());
        // Особые значения пишутся в том же виде, в каком их пишет человек.
        assert!(text.contains(r##"background = "#11111b""##), "{text}");
        assert!(text.contains(r#"from = "22:00""#), "{text}");
        assert!(text.contains("from = 80"), "{text}");
    }

    /// Ошибка проверки знает, где она: редактор подсвечивает это место.
    #[test]
    fn errors_carry_place() {
        let cfg: Config = toml::from_str(
            r#"
            [page.main.key.3]
            widget = "command"
            [[page.main.span]]
            keys = [5, 6]
            text = "a"
            "#,
        )
        .unwrap();
        let err = cfg.validated(Path::new("/")).unwrap_err();
        assert_eq!(err.downcast_ref::<Place>(), Some(&Place::Tile { page: "main".into(), target: Target::Key(3) }));
        assert!(format!("{err:#}").starts_with("[page.main.key.3]: "), "{err:#}");

        let mut cfg = cfg;
        cfg.page.get_mut("main").unwrap().key.clear();
        let err = cfg.validated(Path::new("/")).unwrap_err();
        assert_eq!(err.downcast_ref::<Place>(), Some(&Place::Span { page: "main".into(), index: 0 }));
    }

    #[test]
    fn threshold_input_parsing() {
        assert_eq!(Threshold::parse("22:30").unwrap(), Threshold { value: 1350.0, is_time: true });
        assert_eq!(Threshold::parse("70,5").unwrap(), Threshold { value: 70.5, is_time: false });
        assert!(Threshold::parse("жарко").is_err());
        assert_eq!(Threshold::parse("06:05").unwrap().display(), "06:05");
    }
}
