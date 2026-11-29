mod config;
mod control;
mod daemon;
#[cfg(feature = "gui")]
mod gui;
mod media;
mod pages;
mod panel;
mod script;
mod text;
mod watch;
mod widgets;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use image::{Rgb, RgbImage, imageops};

use crate::{
    config::ConfigSource,
    pages::Layout,
    panel::{COLS, Input, KEY_COUNT, KEY_IMAGE_SIZE, Panel, SIDE_IMAGE_SIZE, SIDE_TILES, Target},
    text::{Rect, TextRenderer, TextStyle},
};

#[derive(Parser)]
#[command(version, about = "Драйвер для Mad Dog GK150K")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Путь к конфигу (по умолчанию ~/.config/voidpanel/config.toml)
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Запустить демон: страницы из конфига, команды по нажатию (по умолчанию)
    Run,
    /// Переключить страницу в работающем демоне
    Page { name: String },
    /// Перечитать конфиг в работающем демоне
    Reload,
    /// Усыпить панель (страница из раздела [sleep])
    Sleep,
    /// Разбудить панель
    Wake,
    /// Как будто нажали кнопку (0–14): проверить скрипты и команды без панели
    Press { key: u8 },
    /// Редактор: страницы, кнопки, тема и сон — с живым превью
    #[cfg(feature = "gui")]
    Gui,
    /// Нарисовать все страницы в PNG, без панели
    Preview {
        #[arg(short, long, default_value = "voidpanel-preview.png")]
        output: PathBuf,
    },
    /// Проверка панели: номера на кнопках и экранчике, вывод нажатий
    Test,
    /// Показать найденные устройства
    Info,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let source = || ConfigSource::new(cli.config.clone());
    match cli.cmd.as_ref().unwrap_or(&Cmd::Run) {
        Cmd::Run => daemon::run(source(), stop_flag()?),
        Cmd::Page { name } => remote(&format!("page {name}")),
        Cmd::Reload => remote("reload"),
        Cmd::Sleep => remote("sleep"),
        Cmd::Wake => remote("wake"),
        Cmd::Press { key } => remote(&format!("press {key}")),
        Cmd::Preview { output } => preview(&source(), output),
        #[cfg(feature = "gui")]
        Cmd::Gui => gui::run(source()),
        Cmd::Test => test(),
        Cmd::Info => info(),
    }
}

/// Оболочка для команд с кнопок и виджетов. `/bin/sh` есть почти везде (и на NixOS) —
/// так команда запустится, даже если у сервиса урезанный PATH.
pub fn shell() -> &'static str {
    if std::path::Path::new("/bin/sh").exists() { "/bin/sh" } else { "sh" }
}

/// Первый Ctrl+C / SIGTERM — аккуратно гасим панель, второй — выходим сразу.
fn stop_flag() -> Result<Arc<AtomicBool>> {
    let flag = Arc::new(AtomicBool::new(false));
    let f = flag.clone();
    ctrlc::set_handler(move || {
        if f.swap(true, Ordering::SeqCst) {
            std::process::exit(130);
        }
    })?;
    Ok(flag)
}

fn remote(command: &str) -> Result<()> {
    println!("{}", control::send(command)?);
    Ok(())
}

// ---------------------------------------------------------------- preview

fn preview(source: &ConfigSource, output: &std::path::Path) -> Result<()> {
    const GAP: u32 = 8;
    const MARGIN: u32 = 16;
    const LABEL: u32 = 28;
    let cfg = source.load()?;
    let theme = cfg.theme();
    let mut text = TextRenderer::new();
    let layout = Layout::build(&cfg, &mut text)?;
    let visuals = pages::preview(&layout, &mut widgets::Sensors::new(), &mut text, &mut |_, _| None)?;

    let pitch = KEY_IMAGE_SIZE + GAP;
    let block_w = u32::from(COLS) * pitch + GAP + SIDE_IMAGE_SIZE;
    let block_h = LABEL + 3 * pitch - GAP;
    let pages = layout.pages.len() as u32;
    let mut sheet = RgbImage::from_pixel(block_w + 2 * MARGIN, MARGIN + pages * (block_h + MARGIN), Rgb([28, 28, 32]));

    for (i, page) in layout.pages.iter().enumerate() {
        let top = MARGIN + i as u32 * (block_h + MARGIN);
        let mark = match (i == layout.start, layout.sleep.as_ref().is_some_and(|s| s.page == i)) {
            (true, _) => " (старт)",
            (_, true) => " (сон)",
            _ => "",
        };
        let style = TextStyle { color: Rgb([200, 200, 210]), font: theme.font.as_deref(), size: Some(16.0) };
        let rect = Rect { x: MARGIN, y: top, w: block_w, h: LABEL - 6 };
        text.draw(&mut sheet, rect, &format!("{}{mark}", page.name), &style, 16.0);

        for (slot, visual) in visuals[i].iter().enumerate() {
            let img = pages::decode_preview(visual.frame(0))?;
            let (x, y) = match Target::from_slot(slot) {
                Target::Key(k) => (u32::from(k % COLS) * pitch, u32::from(k / COLS) * pitch),
                // Плитки экранчика стоят на уровне рядов кнопок.
                Target::Side(t) => (u32::from(COLS) * pitch + GAP, u32::from(t) * pitch + (KEY_IMAGE_SIZE - SIDE_IMAGE_SIZE) / 2),
            };
            imageops::replace(&mut sheet, &img, i64::from(MARGIN + x), i64::from(top + LABEL + y));
        }
    }
    sheet.save(output)?;
    println!("Готово: {} (страниц: {pages})", output.display());
    Ok(())
}

// ---------------------------------------------------------------- test / info

const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(10);

fn test() -> Result<()> {
    if control::daemon_running() {
        bail!("работает демон voidpanel — останови его, иначе два процесса будут рисовать на одной панели");
    }
    let stop = stop_flag()?;
    let mut panel = Panel::open()?;
    match panel.firmware_version() {
        Ok(v) => println!("Прошивка: {v}"),
        Err(e) => println!("Прошивка: не прочиталась ({e})"),
    }

    // Кнопки — номер 0..14, плитки экранчика — 15..17 с рамкой: она должна быть видна целиком.
    let targets = (0..KEY_COUNT).map(Target::Key).chain((0..SIDE_TILES).map(Target::Side));
    let tiles = targets
        .zip(0u8..)
        .map(|(target, n)| {
            let border = matches!(target, Target::Side(_));
            let jpeg = media::encode(&media::number_tile(n, target.image_size(), border))?;
            Ok((target, jpeg))
        })
        .collect::<Result<Vec<_>>>()?;

    panel.init()?;
    panel.set_brightness(100)?;
    panel.clear_all()?;
    let t0 = Instant::now();
    for (target, jpeg) in &tiles {
        panel.write_image(*target, jpeg)?;
    }
    panel.flush()?;
    println!("Отрисовка {} плиток: {} мс", tiles.len(), t0.elapsed().as_millis());
    println!("\nКнопки: напечатанный номер = номер на кнопке, белый квадрат слева вверху.");
    println!("Экранчик: 15 / 16 / 17, жёлтая рамка видна со всех сторон. Ctrl+C — выход.\n");

    let mut next_ping = Instant::now() + KEEP_ALIVE_EVERY;
    let mut last: Option<Instant> = None;
    while !stop.load(Ordering::SeqCst) {
        if let Some(input) = panel.read_input(Duration::from_millis(250))? {
            let now = Instant::now();
            let gap = last.map(|t| format!("+{} мс", (now - t).as_millis())).unwrap_or_default();
            last = Some(now);
            match input {
                Input::Key(key) => println!("кнопка {key:2}   {gap}"),
                Input::Unknown(raw) => println!("неизвестный код {raw:#04x} ({raw})   {gap}"),
            }
        }
        if Instant::now() >= next_ping {
            panel.keep_alive()?;
            next_ping = Instant::now() + KEEP_ALIVE_EVERY;
        }
    }

    panel.clear_all()?;
    panel.shutdown()?;
    Ok(())
}

fn info() -> Result<()> {
    let api = hidapi::HidApi::new()?;
    let mut found = false;
    for d in api.device_list().filter(|d| d.vendor_id() == panel::VID && d.product_id() == panel::PID) {
        found = true;
        println!(
            "{:?}  usage_page={:#06x} usage={:#04x} interface={}",
            d.path(),
            d.usage_page(),
            d.usage(),
            d.interface_number()
        );
    }
    if !found {
        println!("Панель не найдена");
        return Ok(());
    }
    if control::daemon_running() {
        println!("Работает демон voidpanel — прошивку не читаю, чтобы ему не мешать");
        return Ok(());
    }
    match Panel::open().and_then(|p| p.firmware_version()) {
        Ok(v) => println!("Прошивка: {v}"),
        Err(e) => println!("Открыть не удалось: {e:#}"),
    }
    Ok(())
}
