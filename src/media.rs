//! Картинки: загрузка (в том числе GIF / анимированный WebP — сразу по кадрам),
//! вписывание в плитку, наложение с прозрачностью и JPEG под матрицу панели.

use std::{
    collections::HashMap,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result};
use image::{
    AnimationDecoder, DynamicImage, ImageFormat, ImageReader, Rgb, RgbImage, RgbaImage,
    codecs::{gif::GifDecoder, jpeg::JpegEncoder, webp::WebPDecoder},
    imageops::{self, FilterType},
};

const JPEG_QUALITY: u8 = 90;
/// Браузеры показывают кадры с задержкой < 20 мс как 100 мс — делаем так же.
const MIN_FRAME_DELAY: Duration = Duration::from_millis(20);
const FALLBACK_FRAME_DELAY: Duration = Duration::from_millis(100);

/// Готовый кадр плитки.
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub delay: Duration,
}

/// Декодирует файл в кадры. У статичной картинки один кадр с нулевой задержкой.
pub fn decode(path: &Path) -> Result<Vec<(RgbaImage, Duration)>> {
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    let frames = match reader.format() {
        Some(ImageFormat::Gif) => GifDecoder::new(open(path)?)?.into_frames().collect_frames()?,
        Some(ImageFormat::WebP) => {
            let dec = WebPDecoder::new(open(path)?)?;
            if !dec.has_animation() {
                return Ok(vec![(reader.decode()?.into_rgba8(), Duration::ZERO)]);
            }
            dec.into_frames().collect_frames()?
        }
        _ => return Ok(vec![(reader.decode()?.into_rgba8(), Duration::ZERO)]),
    };
    Ok(frames
        .into_iter()
        .map(|f| {
            let (num, den) = f.delay().numer_denom_ms();
            let delay = Duration::from_millis(u64::from(num / den.max(1)));
            let delay = if delay < MIN_FRAME_DELAY { FALLBACK_FRAME_DELAY } else { delay };
            (f.into_buffer(), delay)
        })
        .collect())
}

/// Распакованные картинки по кадрам — общие, чтобы не копировать большие GIF.
pub type Frames = Arc<Vec<(RgbaImage, Duration)>>;

/// Больше этого по короткой стороне исходник не нужен даже при заметном увеличении
/// (плитка — 85 точек), а уменьшенный быстрее вписывать.
const CACHE_SIDE: u32 = 512;
/// Сколько картинок держать в кэше.
const CACHE_ENTRIES: usize = 64;

static CACHE_ON: AtomicBool = AtomicBool::new(false);

struct Cached {
    stamp: (SystemTime, u64),
    frames: Frames,
    used: u64,
}

static CACHE: LazyLock<Mutex<(u64, HashMap<PathBuf, Cached>)>> = LazyLock::new(|| Mutex::new((0, HashMap::new())));

/// Включить кэш распакованных картинок. Редактору он нужен: превью пересобирается на
/// каждую правку, и читать и распаковывать файлы заново — долго. Демону — нет:
/// он собирает раскладку редко, а память лучше не держать.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn enable_cache() {
    CACHE_ON.store(true, Ordering::Relaxed);
}

/// Как `decode`, но через кэш, если он включён: файл читается заново, только если
/// поменялся. Огромные кадры заранее уменьшаются до `CACHE_SIDE` по короткой стороне.
pub fn decode_shared(path: &Path) -> Result<Frames> {
    if !CACHE_ON.load(Ordering::Relaxed) {
        return Ok(Arc::new(decode(path)?));
    }
    let meta = std::fs::metadata(path).with_context(|| format!("{}", path.display()))?;
    let stamp = (meta.modified()?, meta.len());
    {
        let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let (clock, map) = &mut *guard;
        *clock += 1;
        if let Some(c) = map.get_mut(path).filter(|c| c.stamp == stamp) {
            c.used = *clock;
            return Ok(c.frames.clone());
        }
    }
    let frames: Frames = Arc::new(decode(path)?.into_iter().map(|(img, d)| (shrink(img, CACHE_SIDE), d)).collect());
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let (clock, map) = &mut *guard;
    if map.len() >= CACHE_ENTRIES
        && let Some(oldest) = map.iter().min_by_key(|(_, c)| c.used).map(|(p, _)| p.clone())
    {
        map.remove(&oldest);
    }
    map.insert(path.to_path_buf(), Cached { stamp, frames: frames.clone(), used: *clock });
    Ok(frames)
}

/// Уменьшает, если короткая сторона больше `side`.
fn shrink(img: RgbaImage, side: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let short = w.min(h);
    if short <= side {
        return img;
    }
    let k = side as f32 / short as f32;
    imageops::resize(&img, ((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1), FilterType::Triangle)
}

/// Квадрат стороной `size`: масштаб с обрезкой лишнего по центру.
pub fn fit(img: RgbaImage, size: u32) -> RgbaImage {
    DynamicImage::ImageRgba8(img).resize_to_fill(size, size, FilterType::CatmullRom).into_rgba8()
}

/// Как `fit`, но с масштабом и сдвигом: `zoom` 1 — заполнить квадрат (как `fit`),
/// меньше — картинка целиком меньше, по краям прозрачно; `offset` — сдвиг в пикселях плитки.
pub fn place(img: &RgbaImage, size: u32, zoom: f32, offset: [f32; 2]) -> RgbaImage {
    if zoom == 1.0 && offset == [0.0, 0.0] {
        return fit(img.clone(), size);
    }
    let (w, h) = img.dimensions();
    let scale = size as f32 / w.min(h).max(1) as f32 * zoom;
    let (sw, sh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
    let scaled = imageops::resize(img, sw, sh, FilterType::CatmullRom);
    let x = ((size as f32 - sw as f32) / 2.0 + offset[0]).round() as i64;
    let y = ((size as f32 - sh as f32) / 2.0 + offset[1]).round() as i64;
    let mut canvas = RgbaImage::new(size, size);
    imageops::replace(&mut canvas, &scaled, x, y);
    canvas
}

/// Яркость для глаза, 0..=1.
fn luma(c: [u8; 3]) -> f32 {
    (0.2126 * f32::from(c[0]) + 0.7152 * f32::from(c[1]) + 0.0722 * f32::from(c[2])) / 255.0
}

/// Похоже на значок: заметная часть картинки прозрачна.
pub fn looks_like_icon(img: &RgbaImage) -> bool {
    let transparent = img.pixels().filter(|p| p[3] < 128).count();
    transparent * 20 > img.pixels().len()
}

/// Перекраска в цвета плитки. `tint` — силуэт цветом `fg` с прежней прозрачностью;
/// иначе тона: тёмное — более тёмным из `bg`/`fg`, светлое — более светлым.
pub fn recolor(img: &RgbaImage, tint: bool, bg: Rgb<u8>, fg: Rgb<u8>) -> RgbaImage {
    let (dark, light) = if luma(bg.0) <= luma(fg.0) { (bg.0, fg.0) } else { (fg.0, bg.0) };
    let mut out = img.clone();
    for p in out.pixels_mut() {
        let color = if tint {
            fg.0
        } else {
            let l = luma([p[0], p[1], p[2]]);
            std::array::from_fn(|i| (f32::from(dark[i]) + (f32::from(light[i]) - f32::from(dark[i])) * l).round() as u8)
        };
        p.0 = [color[0], color[1], color[2], p[3]];
    }
    out
}

/// Однотонная плитка.
pub fn solid(size: u32, color: Rgb<u8>) -> RgbImage {
    RgbImage::from_pixel(size, size, color)
}

/// Накладывает `img` с учётом прозрачности в левый верхний угол `canvas`.
pub fn overlay(canvas: &mut RgbImage, img: &RgbaImage) {
    for (x, y, src) in img.enumerate_pixels() {
        if x >= canvas.width() || y >= canvas.height() {
            continue;
        }
        let a = u16::from(src[3]);
        let dst = canvas.get_pixel_mut(x, y);
        for i in 0..3 {
            dst[i] = ((u16::from(src[i]) * a + u16::from(dst[i]) * (255 - a)) / 255) as u8;
        }
    }
}

/// Закрашивает прямоугольник цветом `color` с непрозрачностью `alpha` (0..=255).
pub fn shade_rect(canvas: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, color: Rgb<u8>, alpha: u8) {
    let a = u16::from(alpha);
    for py in y..(y + h).min(canvas.height()) {
        for px in x..(x + w).min(canvas.width()) {
            let dst = canvas.get_pixel_mut(px, py);
            for i in 0..3 {
                dst[i] = ((u16::from(color[i]) * a + u16::from(dst[i]) * (255 - a)) / 255) as u8;
            }
        }
    }
}

/// Склеивает одинаковые соседние кадры, складывая задержки.
/// Каждая картинка стоит панели ~30 мс независимо от размера, так что лишний кадр — это дорого.
/// `wrap` — склеивать и через «шов» цикла (последний с первым). Это сдвигает начало
/// анимации, поэтому для кадров, которые должны идти в ногу с соседними, — `false`.
pub fn merge_repeats(frames: Vec<Frame>, wrap: bool) -> Vec<Frame> {
    let mut out: Vec<Frame> = Vec::with_capacity(frames.len());
    for f in frames {
        match out.last_mut() {
            Some(prev) if prev.jpeg == f.jpeg => prev.delay += f.delay,
            _ => out.push(f),
        }
    }
    // Последний кадр совпал с первым — склеиваем через «шов» цикла.
    if wrap && out.len() > 1 && out[0].jpeg == out[out.len() - 1].jpeg {
        let last = out.pop().expect("len > 1");
        out[0].delay += last.delay;
    }
    out
}

fn open(path: &Path) -> Result<BufReader<File>> {
    Ok(BufReader::new(File::open(path).with_context(|| format!("{}", path.display()))?))
}

/// Готовая картинка нужного размера, без масштаба → поворот под матрицу → JPEG.
pub fn encode(rgb: &RgbImage) -> Result<Vec<u8>> {
    // Матрица повёрнута: Rot90 + отражение по обеим осям = Rot270.
    let rgb = imageops::rotate270(rgb);
    let mut out = Vec::with_capacity(8 * 1024);
    JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).encode_image(&rgb)?;
    Ok(out)
}

/// Плитка с номером кнопки для режима проверки.
/// Белый квадрат в левом верхнем углу показывает, правильно ли повёрнута картинка.
/// Рамка (если `border`) — видна ли плитка целиком или обрезана с краёв.
pub fn number_tile(n: u8, size: u32, border: bool) -> RgbImage {
    const SCALE: u32 = 9;
    let white = Rgb([255, 255, 255]);
    let mut img = RgbImage::from_pixel(size, size, hue_to_rgb(f32::from(n) / 15.0));

    let digits = n.to_string().len() as u32;
    let width = digits * 4 * SCALE - SCALE;
    draw_number(&mut img, u32::from(n), (size - width) / 2, (size - 5 * SCALE) / 2, SCALE, white);
    fill_rect(&mut img, 3, 3, 10, 10, white);
    if border {
        draw_frame(&mut img, Rgb([255, 220, 0]));
    }
    img
}

/// Число шрифтом 3×5, каждый пиксель шрифта — квадрат `scale`×`scale`.
fn draw_number(img: &mut RgbImage, n: u32, x: u32, y: u32, scale: u32, color: Rgb<u8>) {
    const FONT: [[u8; 5]; 10] = [
        [0b111, 0b101, 0b101, 0b101, 0b111],
        [0b010, 0b110, 0b010, 0b010, 0b111],
        [0b111, 0b001, 0b111, 0b100, 0b111],
        [0b111, 0b001, 0b111, 0b001, 0b111],
        [0b101, 0b101, 0b111, 0b001, 0b001],
        [0b111, 0b100, 0b111, 0b001, 0b111],
        [0b111, 0b100, 0b111, 0b101, 0b111],
        [0b111, 0b001, 0b001, 0b001, 0b001],
        [0b111, 0b101, 0b111, 0b101, 0b111],
        [0b111, 0b101, 0b111, 0b001, 0b111],
    ];
    for (i, d) in n.to_string().bytes().enumerate() {
        for (row, bits) in FONT[usize::from(d - b'0')].iter().enumerate() {
            for col in 0..3u32 {
                if bits & (0b100 >> col) != 0 {
                    let px = x + i as u32 * 4 * scale + col * scale;
                    fill_rect(img, px, y + row as u32 * scale, scale, scale, color);
                }
            }
        }
    }
}

/// Прямоугольник, обрезанный по границам картинки.
fn fill_rect(img: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, color: Rgb<u8>) {
    for py in y..(y + h).min(img.height()) {
        for px in x..(x + w).min(img.width()) {
            img.put_pixel(px, py, color);
        }
    }
}

/// Рамка толщиной 2 пикселя по краю картинки.
fn draw_frame(img: &mut RgbImage, color: Rgb<u8>) {
    let (w, h) = img.dimensions();
    fill_rect(img, 0, 0, w, 2, color);
    fill_rect(img, 0, h - 2, w, 2, color);
    fill_rect(img, 0, 0, 2, h, color);
    fill_rect(img, w - 2, 0, 2, h, color);
}

fn hue_to_rgb(h: f32) -> Rgb<u8> {
    let (s, v) = (0.65, 0.6);
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
    let (r, g, b) = match i as i32 % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    Rgb([(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(id: u8, ms: u64) -> Frame {
        Frame { jpeg: vec![id], delay: Duration::from_millis(ms) }
    }

    #[test]
    fn merge_repeats_folds_runs_and_loop_seam() {
        let frames = || vec![f(1, 10), f(1, 20), f(2, 30), f(3, 40), f(1, 50)];
        let got = |out: Vec<Frame>| out.iter().map(|x| (x.jpeg[0], x.delay.as_millis())).collect::<Vec<_>>();
        assert_eq!(got(merge_repeats(frames(), true)), [(1, 80), (2, 30), (3, 40)]);
        assert_eq!(got(merge_repeats(frames(), false)), [(1, 30), (2, 30), (3, 40), (1, 50)]);
    }

    #[test]
    fn merge_repeats_all_same_is_single_frame() {
        assert_eq!(merge_repeats(vec![f(7, 10), f(7, 10), f(7, 10)], true).len(), 1);
    }

    #[test]
    fn place_scales_and_moves() {
        // Белый квадрат 10×10 на плитке 20: zoom 0.5 — квадрат 10×10 по центру, вокруг прозрачно.
        let img = RgbaImage::from_pixel(10, 10, image::Rgba([255, 255, 255, 255]));
        let out = place(&img, 20, 0.5, [0.0, 0.0]);
        assert_eq!(out.get_pixel(10, 10)[3], 255);
        assert_eq!(out.get_pixel(2, 2)[3], 0);
        // Сдвиг вправо на 5: левый край картинки — на x = 10.
        let moved = place(&img, 20, 0.5, [5.0, 0.0]);
        assert_eq!(moved.get_pixel(9, 10)[3], 0);
        assert_eq!(moved.get_pixel(10, 10)[3], 255);
    }

    #[test]
    fn recolor_modes() {
        let mut img = RgbaImage::from_pixel(2, 1, image::Rgba([0, 0, 0, 255]));
        img.put_pixel(1, 0, image::Rgba([255, 255, 255, 40]));
        let (bg, fg) = (Rgb([10, 10, 30]), Rgb([200, 220, 255]));
        let duo = recolor(&img, false, bg, fg);
        assert_eq!(duo.get_pixel(0, 0).0, [10, 10, 30, 255]);
        assert_eq!(duo.get_pixel(1, 0).0, [200, 220, 255, 40]);
        // На светлой теме тёмное — тёмным цветом (текстом), светлое — фоном.
        let light = recolor(&img, false, fg, bg);
        assert_eq!(light.get_pixel(0, 0).0, [10, 10, 30, 255]);
        let tint = recolor(&img, true, bg, fg);
        assert_eq!(tint.get_pixel(0, 0).0, [200, 220, 255, 255]);
        assert_eq!(tint.get_pixel(1, 0).0, [200, 220, 255, 40]);
        assert!(looks_like_icon(&img));
    }
}
