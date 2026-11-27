//! Картинки: загрузка (в том числе GIF / анимированный WebP — сразу по кадрам),
//! вписывание в плитку, наложение с прозрачностью и JPEG под матрицу панели.

use std::{fs::File, io::BufReader, path::Path, time::Duration};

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

/// Квадрат стороной `size`: масштаб с обрезкой лишнего по центру.
pub fn fit(img: RgbaImage, size: u32) -> RgbaImage {
    DynamicImage::ImageRgba8(img).resize_to_fill(size, size, FilterType::CatmullRom).into_rgba8()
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
}
