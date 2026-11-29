//! Живое превью: конфиг рисуется тем же кодом, что и в демоне (страницы, текст, виджеты),
//! только в отдельном потоке — крупная гифка или подбор шрифта не подвешивают окно.
//! Кадры приходят обратно картинками и превращаются в текстуры egui.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::{
    config::{Config, Place},
    pages::{self, Layout},
    text::TextRenderer,
    widgets::Sensors,
};

/// Пауза после последней правки перед перерисовкой: не рисовать на каждую букву.
/// Сборка с кэшем картинок занимает десятки миллисекунд, так что пауза короткая.
const DEBOUNCE: Duration = Duration::from_millis(40);
/// Как часто обновлять значения виджетов в превью.
const LIVE_REFRESH: Duration = Duration::from_secs(2);

struct Job {
    generation: u64,
    config: Config,
    base: PathBuf,
}

/// Кадры каждого места каждой страницы: `(имя, [место][кадр])`.
type Pages = Vec<(String, Vec<Vec<(ColorImage, Duration)>>)>;

struct Rendered {
    generation: u64,
    result: Result<Pages, Problem>,
}

/// Почему превью не собралось: текст и, если известно, место в конфиге.
#[derive(Clone, Debug)]
pub struct Problem {
    /// Полностью, с местом: «[page.main.key.3]: …».
    pub text: String,
    /// Без места — для подсказки рядом с самой плиткой.
    pub detail: String,
    pub place: Option<Place>,
}

impl Problem {
    fn from(e: &anyhow::Error) -> Self {
        let place = e.downcast_ref::<Place>().cloned();
        let skip = usize::from(place.is_some());
        let detail = e.chain().skip(skip).map(|c| c.to_string()).collect::<Vec<_>>().join(": ");
        Self { text: format!("{e:#}"), detail, place }
    }
}

pub struct Slot {
    frames: Vec<(TextureHandle, Duration)>,
    total: Duration,
}

pub struct Preview {
    jobs: Sender<Job>,
    results: Receiver<Rendered>,
    generation: u64,
    /// Что отправили последним (TOML) и когда: повтор того же — только для живых значений.
    sent: String,
    sent_at: Instant,
    pending: Option<(Config, String, Instant)>,
    /// Какую сборку показываем сейчас.
    received: u64,
    pages: HashMap<String, Vec<Slot>>,
    /// Ошибка последней сборки (неполный или неверный конфиг).
    pub error: Option<Problem>,
    clock: Instant,
    /// Откуда считать относительные пути картинок (папка своего конфига).
    base: PathBuf,
}

impl Preview {
    pub fn new(ctx: &egui::Context, base: PathBuf) -> Self {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (tx, results) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || worker(job_rx, tx, ctx));
        Self {
            jobs,
            results,
            generation: 0,
            sent: String::new(),
            sent_at: Instant::now(),
            pending: None,
            received: 0,
            pages: HashMap::new(),
            error: None,
            clock: Instant::now(),
            base,
        }
    }

    /// Конфиг поменялся (или нет): перерисовать после паузы, а без изменений — раз в пару
    /// секунд, чтобы виджеты показывали свежие значения.
    pub fn update(&mut self, config: &Config, toml: &str) {
        let now = Instant::now();
        if toml != self.sent && self.pending.as_ref().is_none_or(|(_, t, _)| t != toml) {
            self.pending = Some((config.clone(), toml.to_string(), now));
        }
        let due = match &self.pending {
            Some((_, _, at)) => now.duration_since(*at) >= DEBOUNCE,
            None => now.duration_since(self.sent_at) >= LIVE_REFRESH,
        };
        if !due {
            return;
        }
        let (config, toml) = match self.pending.take() {
            Some((c, t, _)) => (c, t),
            None => (config.clone(), toml.to_string()),
        };
        self.generation += 1;
        self.sent = toml;
        self.sent_at = now;
        self.jobs.send(Job { generation: self.generation, config, base: self.base.clone() }).ok();
    }

    /// Забирает готовые кадры и загружает их в текстуры.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(r) = self.results.try_recv() {
            if r.generation != self.generation {
                continue;
            }
            self.received = r.generation;
            match r.result {
                Err(e) => self.error = Some(e),
                Ok(pages) => {
                    self.error = None;
                    self.pages = pages
                        .into_iter()
                        .map(|(name, slots)| {
                            let slots = slots
                                .into_iter()
                                .enumerate()
                                .map(|(i, frames)| {
                                    let frames: Vec<_> = frames
                                        .into_iter()
                                        .enumerate()
                                        .map(|(f, (img, d))| {
                                            (ctx.load_texture(format!("{name}/{i}/{f}"), img, TextureOptions::LINEAR), d)
                                        })
                                        .collect();
                                    let total = frames.iter().map(|(_, d)| *d).sum();
                                    Slot { frames, total }
                                })
                                .collect();
                            (name, slots)
                        })
                        .collect();
                }
            }
        }
    }

    /// Превью показывает последнюю правку: ничего не ждёт отрисовки.
    pub fn settled(&self) -> bool {
        self.pending.is_none() && self.received == self.generation
    }

    /// Текущий кадр места `slot` страницы `page` и сколько ему ещё показываться.
    pub fn frame(&self, page: &str, slot: usize) -> Option<(&TextureHandle, Option<Duration>)> {
        let s = self.pages.get(page)?.get(slot)?;
        if s.frames.len() <= 1 || s.total.is_zero() {
            return s.frames.first().map(|(t, _)| (t, None));
        }
        let mut t = Duration::from_nanos((self.clock.elapsed().as_nanos() % s.total.as_nanos()) as u64);
        for (tex, d) in &s.frames {
            if t < *d {
                return Some((tex, Some(*d - t)));
            }
            t -= *d;
        }
        s.frames.first().map(|(t, _)| (t, None))
    }
}

/// Вывод команды держим несколько секунд: превью перерисовывается часто, а команда
/// могла бы быть и не мгновенной.
const COMMAND_CACHE: Duration = Duration::from_secs(4);
/// Дольше превью команду не ждёт — демон дождётся, а окну тормозить незачем.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);

type CommandCache = HashMap<String, (Instant, Result<String, String>)>;

fn worker(jobs: Receiver<Job>, results: Sender<Rendered>, ctx: egui::Context) {
    // Превью пересобирается на каждую правку — картинки пусть читаются один раз.
    crate::media::enable_cache();
    let mut text = TextRenderer::new();
    let mut sensors = Sensors::new();
    let mut cache = CommandCache::new();
    while let Ok(mut job) = jobs.recv() {
        // Пока рисовали, могли прийти новые правки — берём только последнюю.
        while let Ok(newer) = jobs.try_recv() {
            job = newer;
        }
        let result = render(&job, &mut text, &mut sensors, &mut cache).map_err(|e| Problem::from(&e));
        if results.send(Rendered { generation: job.generation, result }).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

fn render(job: &Job, text: &mut TextRenderer, sensors: &mut Sensors, cache: &mut CommandCache) -> anyhow::Result<Pages> {
    let config = job.config.validated(&job.base)?;
    let layout = Layout::build(&config, text)?;
    let mut run = |cmd: &str, timeout: Duration| {
        let fresh = cache.get(cmd).filter(|(at, _)| at.elapsed() < COMMAND_CACHE).map(|(_, r)| r.clone());
        Some(fresh.unwrap_or_else(|| {
            let r = crate::widgets::run_command(cmd, timeout.min(COMMAND_TIMEOUT));
            cache.insert(cmd.to_string(), (Instant::now(), r.clone()));
            r
        }))
    };
    let visuals = pages::preview(&layout, sensors, text, &mut run)?;
    layout
        .pages
        .iter()
        .zip(visuals)
        .map(|(page, slots)| {
            let slots = slots
                .iter()
                .map(|visual| {
                    let frames = match visual {
                        pages::Visual::Static(jpeg) => vec![(to_image(jpeg)?, Duration::ZERO)],
                        pages::Visual::Animated(frames) => {
                            frames.iter().map(|f| Ok((to_image(&f.jpeg)?, f.delay))).collect::<anyhow::Result<_>>()?
                        }
                    };
                    Ok(frames)
                })
                .collect::<anyhow::Result<_>>()?;
            Ok((page.name.clone(), slots))
        })
        .collect()
}

fn to_image(jpeg: &[u8]) -> anyhow::Result<ColorImage> {
    let img = pages::decode_preview(jpeg)?;
    Ok(ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw()))
}
