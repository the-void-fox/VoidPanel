//! Демон: держит панель, показывает страницы, обновляет виджеты, засыпает и просыпается,
//! обрабатывает нажатия и команды из сокета.
//!
//! Всё общение с панелью — в одном потоке. Сокет и команды виджетов работают в своих
//! потоках и присылают события через канал; основной цикл разбирает его между чтениями.
//! `view` — что должно быть на каждом месте; на панель уходят только изменившиеся места.
//!
//! Скрипты (`script.rs`) вызываются здесь же, в потоке панели: их просьбы (сменить вид
//! кнопки, страницу, запустить команду) выполняются сразу после вызова. Что скрипт
//! поставил на место, лежит в `overrides` поверх раскладки из конфига.

use std::{
    collections::{HashMap, VecDeque, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use anyhow::Result;

use crate::{
    config::{self, Config, ConfigSource, TileConfig},
    control::{self, Envelope, Request},
    pages::{Content, Layout, Visual, Widget, WidgetKey},
    panel::{COLS, Input, KEY_COUNT, KEY_IMAGE_SIZE, Panel, SIDE_IMAGE_SIZE, SLOTS, Target},
    script::{self, Action, Scripts},
    text::TextRenderer,
    watch,
    widgets::{self, Reading, Sensors, Source},
};

const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(10);
/// Дольше этого не висим на чтении панели: столько максимум ждёт событие из канала.
const MAX_WAIT: Duration = Duration::from_millis(50);
const RECONNECT_EVERY: Duration = Duration::from_secs(2);
/// Как часто проверять, не поменялся ли файл конфига.
const CONFIG_CHECK_EVERY: Duration = Duration::from_secs(2);
/// Сколько событий скриптов подряд разбирать: сон и пробуждение по кругу не повесят демон.
const SCRIPT_EVENTS_PER_TICK: usize = 64;

pub enum Event {
    Control(Envelope),
    /// Вывод команды виджета. `generation` отсекает ответы для уже ушедшей страницы.
    Output { generation: u64, slot: usize, result: Result<String, String> },
    /// ПК засыпает: нарисовать экран сна и сообщить в `done` — тогда система уснёт.
    Suspend { done: Sender<()> },
    /// ПК проснулся.
    Resume,
    /// Пользователь отошёл от ПК (`idle: true`) или вернулся.
    PcIdle { generation: u64, idle: bool },
}

pub fn run(source: ConfigSource, stop: Arc<AtomicBool>) -> Result<()> {
    let mut text = TextRenderer::new();
    let cfg = source.load()?;
    let layout = Layout::build(&cfg, &mut text)?;
    println!("Конфиг: {} (страниц: {})", source.main_path().display(), layout.pages.len());
    let scripts = load_scripts(&cfg, &layout);

    let (tx, rx) = mpsc::channel();
    let socket = control::serve(tx.clone())?;
    // Подделке панели (проверка без железа) незачем задерживать сон системы.
    if std::env::var_os(FAKE_PANEL).is_none() {
        watch::suspend(tx.clone());
    }

    let now = Instant::now();
    let mut daemon = Daemon {
        source,
        text,
        page: layout.start,
        layout,
        brightness: cfg.brightness,
        rx,
        tx,
        stop,
        redraw: false,
        view: Vec::new(),
        page_start: now,
        widgets: Vec::new(),
        generation: 0,
        sensors: Sensors::new(),
        announce: None,
        sleeping: None,
        last_activity: now,
        pc_idle: None,
        idle_generation: 0,
        idle_after: None,
        suspend_ack: None,
        config_stamps: Vec::new(),
        config_checked: now,
        connected: false,
        cfg,
        scripts,
        overrides: HashMap::new(),
        script_events: VecDeque::new(),
        shown_page: None,
    };
    daemon.run_scripts();
    daemon.config_stamps = daemon.stamps();
    daemon.sync_idle_watcher();
    let result = daemon.main_loop();
    std::fs::remove_file(socket).ok();
    result
}

struct Daemon {
    source: ConfigSource,
    text: TextRenderer,
    layout: Layout,
    page: usize,
    /// Обычная яркость (во сне может быть своя, см. `wanted_brightness`).
    brightness: u8,
    rx: Receiver<Event>,
    tx: Sender<Event>,
    stop: Arc<AtomicBool>,
    /// Страница или раскладка поменялась — пересобрать `view`.
    redraw: bool,
    /// Что должно быть на каждом месте текущей страницы.
    view: Vec<SlotView>,
    /// Начало отсчёта анимаций страницы — общее, чтобы они шли в ногу.
    page_start: Instant,
    /// Виджеты текущей страницы.
    widgets: Vec<WidgetRun>,
    generation: u64,
    sensors: Sensors,
    /// Напечатать в лог, как быстро нарисовалась новая страница.
    announce: Option<(String, Instant)>,
    sleeping: Option<Sleeping>,
    /// Последнее нажатие или команда — от него считается бездействие панели.
    last_activity: Instant,
    /// Бездействие ПК по данным композитора; `None` — композитор не сообщает.
    pc_idle: Option<bool>,
    /// Отсекает события от слежения за бездействием со старым `after`.
    idle_generation: u64,
    /// С какими настройками (`after`, учитывать запреты) запущено слежение.
    idle_after: Option<(Duration, bool)>,
    /// Подтвердить logind, что экран сна нарисован.
    suspend_ack: Option<Sender<()>>,
    /// Какими были файлы конфига при последней загрузке — чтобы заметить правку.
    config_stamps: Vec<Option<Stamp>>,
    config_checked: Instant,
    /// Панель сейчас подключена (для `status`).
    connected: bool,
    /// Конфиг, по которому собрана раскладка: от его плиток `set()` в скриптах берёт вид.
    cfg: Config,
    scripts: Scripts,
    /// Что скрипты поставили на места: (страница, место) → картинка поверх конфига.
    overrides: HashMap<(usize, usize), Visual>,
    script_events: VecDeque<script::Event>,
    /// О какой странице скрипты уже знают (`on_page`).
    shown_page: Option<String>,
}

/// Куда на самом деле указывает конфиг (NixOS меняет цель ссылки), когда менялся и какого размера.
type Stamp = (PathBuf, SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let real = std::fs::canonicalize(path).ok()?;
    let meta = std::fs::metadata(&real).ok()?;
    Some((real, meta.modified().ok()?, meta.len()))
}

struct Sleeping {
    /// Куда вернуться при пробуждении (по имени — переживает перезагрузку конфига).
    return_page: String,
    reason: SleepReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SleepReason {
    /// Никто не трогал ни панель, ни ПК. Будит возвращение к ПК.
    Idle,
    /// ПК ушёл в сон. Будит выход из сна.
    Suspend,
    /// `voidpanel sleep`. Будит только нажатие или `voidpanel wake`.
    Command,
}

struct SlotView {
    visual: Visual,
    /// Какой кадр сейчас должен быть на панели.
    pos: usize,
    /// Поменялось с прошлой отправки.
    dirty: bool,
}

impl SlotView {
    fn new(visual: Visual, elapsed: Duration) -> Self {
        let pos = visual.frame_at(elapsed).0;
        Self { visual, pos, dirty: true }
    }
}

struct WidgetRun {
    slot: usize,
    due: Instant,
    /// Команда виджета ещё выполняется — новую не запускаем.
    running: bool,
    key: Option<WidgetKey>,
}

/// Состояние подключённой панели.
struct Session {
    panel: Device,
    /// Хэш JPEG, который сейчас на каждом месте; `None` — неизвестно.
    shown: [Option<u64>; SLOTS],
    brightness: Option<u8>,
    next_ping: Instant,
}

impl Daemon {
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn main_loop(&mut self) -> Result<()> {
        let mut last_err = String::new();
        while !self.stopping() {
            match Device::open() {
                Ok(panel) => {
                    last_err.clear();
                    println!("Панель подключена");
                    self.connected = true;
                    let result = self.session(panel);
                    self.connected = false;
                    match result {
                        Ok(()) => break,
                        Err(e) => eprintln!("Связь с панелью потеряна: {e:#}"),
                    }
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    if msg != last_err {
                        eprintln!("{msg} — жду подключения…");
                        last_err = msg;
                    }
                }
            }
            // Пока панели нет, команды всё равно принимаем: страница запомнится.
            let until = Instant::now() + RECONNECT_EVERY;
            while !self.stopping() {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                match self.rx.recv_timeout(left.min(Duration::from_millis(250))) {
                    Ok(event) => {
                        self.handle(event);
                        self.run_scripts();
                        // Панели нет — рисовать нечего, не задерживаем сон системы.
                        self.ack_suspend();
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        self.check_config_file();
                        self.fire_script_timers();
                        self.run_scripts();
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        Ok(())
    }

    /// Один сеанс с подключённой панелью. `Ok` — остановка по сигналу, `Err` — обрыв.
    fn session(&mut self, panel: Device) -> Result<()> {
        let mut s = Session { panel, shown: [None; SLOTS], brightness: None, next_ping: Instant::now() + KEEP_ALIVE_EVERY };
        s.panel.init()?;
        s.panel.clear_all()?;
        self.rebuild_view();

        loop {
            if self.stopping() {
                s.panel.clear_all()?;
                s.panel.shutdown()?;
                println!("Остановлено");
                return Ok(());
            }

            while let Ok(event) = self.rx.try_recv() {
                self.handle(event);
            }
            self.check_config_file();
            self.check_idle();
            let brightness = self.wanted_brightness();
            if s.brightness != Some(brightness) {
                s.panel.set_brightness(brightness)?;
                s.brightness = Some(brightness);
            }
            if self.redraw {
                self.rebuild_view();
            }
            self.fire_script_timers();
            self.run_scripts();
            self.update_widgets();
            self.step_animations();
            self.apply(&mut s)?;
            self.ack_suspend();

            let deadline = self.next_deadline().unwrap_or(s.next_ping).min(s.next_ping);
            let wait = deadline.saturating_duration_since(Instant::now()).min(MAX_WAIT);
            match s.panel.read_input(wait)? {
                Some(Input::Key(key)) => self.press(Target::Key(key).slot()),
                Some(Input::Unknown(raw)) => eprintln!("неизвестный код от панели: {raw:#04x}"),
                None => {}
            }

            if Instant::now() >= s.next_ping {
                s.panel.keep_alive()?;
                s.next_ping = Instant::now() + KEEP_ALIVE_EVERY;
            }
        }
    }

    /// Собирает `view` текущей страницы и сразу снимает показания встроенных виджетов,
    /// чтобы на панель ушли настоящие значения, а не заглушки.
    fn rebuild_view(&mut self) {
        self.redraw = false;
        self.generation += 1;
        let now = Instant::now();
        self.page_start = now;
        let page = &self.layout.pages[self.page];
        self.view = page
            .tiles
            .iter()
            .map(|t| match &t.content {
                Content::Static(v) => SlotView::new(v.clone(), Duration::ZERO),
                Content::Widget(w) => SlotView::new(w.placeholder.clone(), Duration::ZERO),
            })
            .collect();
        self.widgets = page
            .tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| matches!(t.content, Content::Widget(_)))
            .map(|(slot, _)| WidgetRun { slot, due: now, running: false, key: None })
            .collect();
        self.announce = Some((page.name.clone(), now));
        let name = page.name.clone();
        // Что скрипты поставили на эту страницу — поверх конфига; виджеты там молчат.
        for (&(p, slot), visual) in &self.overrides {
            if p == self.page && slot < self.view.len() {
                self.view[slot] = SlotView::new(visual.clone(), Duration::ZERO);
            }
        }
        let (overrides, current) = (&self.overrides, self.page);
        self.widgets.retain(|w| !overrides.contains_key(&(current, w.slot)));
        if self.shown_page.as_deref() != Some(name.as_str()) {
            self.shown_page = Some(name.clone());
            self.script_events.push_back(script::Event::Page(name));
        }
        self.update_widgets();
    }

    fn update_widgets(&mut self) {
        let now = Instant::now();
        let elapsed = now - self.page_start;
        let page = &self.layout.pages[self.page];
        for run in &mut self.widgets {
            if run.running || run.due > now {
                continue;
            }
            let Content::Widget(w) = &page.tiles[run.slot].content else { continue };
            run.due = now + w.interval;
            match &w.source {
                Source::Command { run: cmd, timeout } => {
                    run.running = true;
                    let (tx, cmd, timeout) = (self.tx.clone(), cmd.clone(), *timeout);
                    let (generation, slot) = (self.generation, run.slot);
                    thread::spawn(move || {
                        let result = widgets::run_command(&cmd, timeout);
                        tx.send(Event::Output { generation, slot, result }).ok();
                    });
                }
                source => {
                    let reading = self.sensors.read(source);
                    show_reading(w, run, &reading, &mut self.view[run.slot], elapsed, &mut self.text);
                }
            }
        }
    }

    /// Переключает кадры анимаций по общим часам страницы.
    fn step_animations(&mut self) {
        let elapsed = self.page_start.elapsed();
        for v in &mut self.view {
            let pos = v.visual.frame_at(elapsed).0;
            if pos != v.pos {
                v.pos = pos;
                v.dirty = true;
            }
        }
    }

    /// Отправляет на панель изменившиеся места одним пакетом.
    fn apply(&mut self, s: &mut Session) -> Result<()> {
        let mut sent = 0;
        for (slot, v) in self.view.iter_mut().enumerate() {
            if v.dirty {
                v.dirty = false;
                sent += usize::from(send(s, slot, v.visual.frame(v.pos))?);
            }
        }
        if sent > 0 {
            s.panel.flush()?;
        }
        if let Some((name, at)) = self.announce.take() {
            println!("Страница «{name}» ({sent} плиток обновлено за {} мс)", at.elapsed().as_millis());
        }
        Ok(())
    }

    /// Ближайший момент, когда что-то надо перерисовать.
    fn next_deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        let elapsed = now - self.page_start;
        // +1 мс, чтобы проснуться уже после смены кадра, а не за миг до неё.
        let anims = self.view.iter().filter_map(|v| v.visual.frame_at(elapsed).1).map(|left| now + left + Duration::from_millis(1));
        let widgets = self.widgets.iter().filter(|w| !w.running).map(|w| w.due);
        anims.chain(widgets).chain(self.scripts.next_timer()).min()
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Control(env) => self.serve(env),
            Event::Suspend { done } => {
                if self.layout.sleep.is_some() {
                    self.enter_sleep(SleepReason::Suspend).ok();
                }
                self.suspend_ack = Some(done);
            }
            Event::Resume => {
                if self.sleeping.as_ref().is_some_and(|s| s.reason == SleepReason::Suspend) {
                    self.wake();
                }
            }
            Event::PcIdle { generation, idle } => {
                if generation != self.idle_generation {
                    return;
                }
                if self.pc_idle.is_none() {
                    println!("Бездействие ПК отслеживается через Wayland");
                }
                self.pc_idle = Some(idle);
                if !idle && self.sleeping.as_ref().is_some_and(|s| s.reason == SleepReason::Idle) {
                    self.wake();
                }
            }
            Event::Output { generation, slot, result } => {
                if generation != self.generation {
                    return;
                }
                let elapsed = self.page_start.elapsed();
                let page = &self.layout.pages[self.page];
                let Some(run) = self.widgets.iter_mut().find(|r| r.slot == slot) else { return };
                run.running = false;
                let Content::Widget(w) = &page.tiles[slot].content else { return };
                let reading = widgets::command_reading(result);
                show_reading(w, run, &reading, &mut self.view[slot], elapsed, &mut self.text);
            }
        }
    }

    fn press(&mut self, slot: usize) {
        let now = Instant::now();
        let was_sleeping = self.sleeping.is_some();
        // Сначала скрипты: съеденное нажатие не будит панель и не запускает команду.
        self.scripts.record_press(slot, now);
        self.script_context();
        let consumed = self.scripts.handle(script::Event::Press(slot));
        self.run_scripts();
        if consumed {
            if self.sleeping.is_none() {
                self.last_activity = now;
            }
            println!("[{slot:2}] скрипт");
            return;
        }
        // Во сне нажатие только будит — случайно запустить команду спросонья не хочется.
        if self.wake() || was_sleeping {
            return;
        }
        let tile = &self.layout.pages[self.page].tiles[slot];
        match (&tile.command, tile.goto) {
            (None, None) => println!("[{slot:2}] не назначена"),
            (cmd, goto) => {
                if let Some(cmd) = cmd {
                    println!("[{slot:2}] {cmd}");
                    spawn(cmd);
                    self.refresh_command_widgets_soon();
                }
                if let Some(page) = goto {
                    self.page = page;
                    self.redraw = true;
                }
            }
        }
    }

    /// Кнопка могла поменять то, что показывают виджеты-команды (громкость, плеер), —
    /// перечитать их чуть позже, когда команда успеет отработать, а не ждать интервала.
    fn refresh_command_widgets_soon(&mut self) {
        let soon = Instant::now() + Duration::from_millis(200);
        let page = &self.layout.pages[self.page];
        for run in &mut self.widgets {
            if let Content::Widget(w) = &page.tiles[run.slot].content
                && matches!(w.source, Source::Command { .. })
            {
                run.due = run.due.min(soon);
            }
        }
    }

    // ------------------------------------------------------------ сон

    fn wanted_brightness(&self) -> u8 {
        match (&self.sleeping, &self.layout.sleep) {
            (Some(_), Some(spec)) => spec.brightness.unwrap_or(self.brightness),
            _ => self.brightness,
        }
    }

    /// Засыпает, когда `after` не трогали панель и (если композитор сообщает) сам ПК.
    fn check_idle(&mut self) {
        let after = self.layout.sleep.as_ref().and_then(|s| s.after);
        if let Some(after) = after
            && self.sleeping.is_none()
            && self.last_activity.elapsed() >= after
            && self.pc_idle.unwrap_or(true)
        {
            self.enter_sleep(SleepReason::Idle).ok();
        }
    }

    /// Запускает слежение за бездействием ПК с текущим `after` (или останавливает).
    fn sync_idle_watcher(&mut self) {
        let wanted = self.layout.sleep.as_ref().and_then(|s| Some((s.after?, s.respect_inhibitors)));
        if wanted == self.idle_after {
            return;
        }
        self.idle_after = wanted;
        self.idle_generation += 1;
        self.pc_idle = None;
        if let Some((after, respect)) = wanted {
            watch::idle(after, respect, self.idle_generation, self.tx.clone());
        }
    }

    fn ack_suspend(&mut self) {
        if let Some(done) = self.suspend_ack.take() {
            done.send(()).ok();
        }
    }

    fn enter_sleep(&mut self, reason: SleepReason) -> Result<(), String> {
        let Some(spec) = &self.layout.sleep else {
            return Err("в конфиге нет раздела [sleep]".into());
        };
        if self.sleeping.is_some() {
            return Ok(());
        }
        self.sleeping = Some(Sleeping { return_page: self.layout.pages[self.page].name.clone(), reason });
        self.page = spec.page;
        self.redraw = true;
        self.script_events.push_back(script::Event::Sleep);
        println!("Сон ({})", match reason {
            SleepReason::Idle => "бездействие",
            SleepReason::Suspend => "ПК засыпает",
            SleepReason::Command => "по команде",
        });
        Ok(())
    }

    /// Будит, если спит. `true` — действительно спала.
    fn wake(&mut self) -> bool {
        self.last_activity = Instant::now();
        let Some(sleeping) = self.sleeping.take() else { return false };
        self.page = self.layout.find(&sleeping.return_page).unwrap_or(self.layout.start);
        self.redraw = true;
        self.script_events.push_back(script::Event::Wake);
        println!("Проснулась");
        true
    }

    // ------------------------------------------------------------ скрипты

    /// Скриптам — что сейчас на панели (перед каждым их вызовом).
    fn script_context(&self) {
        self.scripts.set_context(&self.layout.pages[self.page].name, self.sleeping.is_some());
    }

    fn fire_script_timers(&mut self) {
        let now = Instant::now();
        if self.scripts.next_timer().is_some_and(|t| t <= now) {
            self.script_context();
            self.scripts.fire_timers(now);
        }
    }

    /// Выполняет просьбы скриптов и раздаёт им накопившиеся события.
    fn run_scripts(&mut self) {
        let mut budget = SCRIPT_EVENTS_PER_TICK;
        loop {
            self.apply_script_actions();
            let Some(event) = self.script_events.pop_front() else { return };
            if budget == 0 {
                eprintln!("скрипты: слишком много событий подряд (сон и пробуждение по кругу?) — остальные пропущены");
                self.script_events.clear();
                return;
            }
            budget -= 1;
            self.script_context();
            self.scripts.handle(event);
        }
    }

    fn apply_script_actions(&mut self) {
        for action in self.scripts.take_actions() {
            match action {
                Action::Set { slot, look, remove } => self.script_set(slot, look, &remove),
                Action::Reset(None) => {
                    let current = self.page;
                    let mine: Vec<usize> = self.overrides.keys().filter(|(p, _)| *p == current).map(|(_, s)| *s).collect();
                    self.overrides.clear();
                    for slot in mine {
                        self.restore_slot(slot);
                    }
                }
                Action::Reset(Some(slot)) => {
                    if self.overrides.remove(&(self.page, slot)).is_some() {
                        self.restore_slot(slot);
                    }
                }
                Action::Span(span) => match self.layout.render_span(&span, &mut self.text) {
                    Ok(parts) => parts.into_iter().for_each(|(t, v)| self.show_override(t.slot(), v)),
                    Err(e) => eprintln!("скрипт: span(): {e:#}"),
                },
                Action::Page(name) => {
                    if let Some(i) = self.layout.find(&name) {
                        // Как и выбор страницы из сокета, это важнее сна.
                        if self.sleeping.take().is_some() {
                            self.script_events.push_back(script::Event::Wake);
                        }
                        self.last_activity = Instant::now();
                        self.page = i;
                        self.redraw = true;
                    }
                }
                Action::Sleep => {
                    if let Err(e) = self.enter_sleep(SleepReason::Command) {
                        eprintln!("скрипт: sleep(): {e}");
                    }
                }
                Action::Wake => {
                    self.wake();
                }
                Action::Run(cmd) => {
                    println!("[скрипт] {cmd}");
                    spawn(&cmd);
                    self.refresh_command_widgets_soon();
                }
            }
        }
    }

    /// `set()`: поля из скрипта поверх плитки из конфига (без её виджета и действий).
    fn script_set(&mut self, slot: usize, look: toml::Table, remove: &[String]) {
        let mut table = toml::Table::try_from(self.base_tile(slot)).unwrap_or_default();
        for k in remove {
            table.remove(k);
        }
        table.extend(look);
        let mut tile: TileConfig = match table.try_into() {
            Ok(t) => t,
            Err(e) => return eprintln!("скрипт: set({slot}): {e}"),
        };
        if let Some(img) = &mut tile.image {
            let dir = self.source.main_path().parent().map(Path::to_path_buf).unwrap_or_default();
            *img = config::resolve(&dir, img);
        }
        match self.layout.render_tile(&tile, Target::from_slot(slot), &mut self.text) {
            Ok(visual) => self.show_override(slot, visual),
            Err(e) => eprintln!("скрипт: set({slot}): {e:#}"),
        }
    }

    /// Вид места в конфиге, от которого `set()` меняет только названные поля.
    fn base_tile(&self, slot: usize) -> TileConfig {
        let target = Target::from_slot(slot);
        let Some(page) = self.cfg.page.get(&self.layout.pages[self.page].name) else { return TileConfig::default() };
        if let Some((_, t)) = Config::tiles(page).find(|(t, _)| *t == target) {
            return match t.widget {
                // Шаблон виджета ({value}) без значения бессмыслен — только цвета.
                Some(_) => TileConfig { background: t.background, foreground: t.foreground, ..Default::default() },
                None => TileConfig { command: None, page: None, ..t.clone() },
            };
        }
        match page.span.iter().find(|s| s.targets().contains(&target)) {
            Some(span) => TileConfig { background: span.background, foreground: span.foreground, ..Default::default() },
            None => TileConfig::default(),
        }
    }

    fn show_override(&mut self, slot: usize, visual: Visual) {
        if let Some(v) = self.view.get_mut(slot) {
            *v = SlotView::new(visual.clone(), self.page_start.elapsed());
        }
        self.widgets.retain(|w| w.slot != slot);
        self.overrides.insert((self.page, slot), visual);
    }

    /// Место текущей страницы — снова как в конфиге (виджет оживает).
    fn restore_slot(&mut self, slot: usize) {
        let Some(tile) = self.layout.pages[self.page].tiles.get(slot) else { return };
        let visual = match &tile.content {
            Content::Static(v) => v.clone(),
            Content::Widget(w) => {
                if !self.widgets.iter().any(|r| r.slot == slot) {
                    self.widgets.push(WidgetRun { slot, due: Instant::now(), running: false, key: None });
                }
                w.placeholder.clone()
            }
        };
        if let Some(v) = self.view.get_mut(slot) {
            *v = SlotView::new(visual, self.page_start.elapsed());
        }
    }

    // ------------------------------------------------------------ команды

    fn serve(&mut self, env: Envelope) {
        let result = match env.request {
            // Машиночитаемо: «ключ=значение» через пробел; имя страницы — последним, в нём бывают пробелы.
            Request::Status => Ok(format!(
                "panel={} sleeping={} scripts={} script_errors={} page={}",
                if self.connected { "yes" } else { "no" },
                if self.sleeping.is_some() { "yes" } else { "no" },
                self.scripts.names().len(),
                self.scripts.errors().len(),
                self.layout.pages[self.page].name
            )),
            Request::Page(name) => match self.layout.find(&name) {
                Some(i) => {
                    // Явный выбор страницы важнее сна.
                    self.sleeping = None;
                    self.last_activity = Instant::now();
                    self.page = i;
                    self.redraw = true;
                    Ok(format!("страница «{name}»"))
                }
                None => Err(format!("нет страницы «{name}»")),
            },
            Request::Sleep => self.enter_sleep(SleepReason::Command).map(|()| "сплю".into()),
            Request::Press(key) if key < KEY_COUNT => {
                self.press(usize::from(key));
                Ok(format!("нажата кнопка {key}"))
            }
            Request::Press(key) => Err(format!("кнопки {key} нет: 0–{}", KEY_COUNT - 1)),
            // Ответ — одна строка: ошибки через табуляцию.
            Request::ScriptErrors => Ok(self.scripts.errors().iter().map(|e| e.replace(['\t', '\n'], " ")).collect::<Vec<_>>().join("\t")),
            Request::Wake => Ok(if self.wake() { "проснулась".into() } else { "и так не спит".into() }),
            Request::Reload => self.reload().map_err(|e| format!("{e:#}")),
        };
        env.reply.send(result).ok();
    }

    /// Конфиг и скрипты: правка любого файла перечитывает всё.
    fn stamps(&self) -> Vec<Option<Stamp>> {
        self.source.watched().iter().chain(&self.cfg.scripts).map(|p| stamp(p)).collect()
    }

    /// Перечитывает конфиг, если файл поменялся (правка руками, редактор или пересборка NixOS).
    fn check_config_file(&mut self) {
        if self.config_checked.elapsed() < CONFIG_CHECK_EVERY {
            return;
        }
        self.config_checked = Instant::now();
        let now = self.stamps();
        if now == self.config_stamps {
            return;
        }
        // Запоминаем сразу: если в файле ошибка, не повторять её каждые 2 секунды.
        self.config_stamps = now;
        println!("Конфиг изменился на диске");
        if let Err(e) = self.reload() {
            eprintln!("Не удалось перечитать конфиг, остаётся прежний: {e:#}");
        }
    }

    /// Перечитывает конфиг. При ошибке остаётся старый — панель не гаснет из-за опечатки.
    fn reload(&mut self) -> Result<String> {
        self.config_stamps = self.stamps();
        let cfg = self.source.load()?;
        let layout = Layout::build(&cfg, &mut self.text)?;
        let current = &self.layout.pages[self.page].name;
        self.page = layout.find(current).unwrap_or(layout.start);
        self.layout = layout;
        self.brightness = cfg.brightness;
        self.redraw = true;
        if self.sleeping.is_some() && self.layout.sleep.is_none() {
            self.wake();
        }
        self.sync_idle_watcher();
        // Скрипты — заново, с чистого листа: их картинки и таймеры уходят.
        self.overrides.clear();
        self.scripts = load_scripts(&cfg, &self.layout);
        self.shown_page = None;
        self.cfg = cfg;
        self.config_stamps = self.stamps();
        self.run_scripts();
        let msg = format!("конфиг перечитан, страниц: {}", self.layout.pages.len());
        println!("{msg}");
        Ok(msg)
    }
}

fn load_scripts(cfg: &Config, layout: &Layout) -> Scripts {
    let scripts = Scripts::load(&cfg.scripts, layout.pages.iter().map(|p| p.name.clone()).collect());
    if !scripts.is_empty() {
        println!("Скрипты: {}", scripts.names().join(", "));
    }
    scripts
}

/// Перерисовывает виджет, если от нового значения что-то поменялось на картинке.
fn show_reading(w: &Widget, run: &mut WidgetRun, reading: &Reading, view: &mut SlotView, elapsed: Duration, text: &mut TextRenderer) {
    let key = w.key(reading);
    if run.key.as_ref() == Some(&key) {
        return;
    }
    match w.render(&key, text) {
        Ok(visual) => {
            // Кадр берётся по общим часам страницы: гифка под меняющимся числом не дёргается.
            *view = SlotView::new(visual, elapsed);
            run.key = Some(key);
        }
        Err(e) => eprintln!("виджет на месте {}: {e:#}", run.slot),
    }
}

/// Отправляет картинку на место, если там сейчас другая. `true` — отправили.
fn send(s: &mut Session, slot: usize, jpeg: &[u8]) -> Result<bool> {
    let mut h = DefaultHasher::new();
    jpeg.hash(&mut h);
    let hash = h.finish();
    if s.shown[slot] == Some(hash) {
        return Ok(false);
    }
    s.panel.write_image(Target::from_slot(slot), jpeg)?;
    s.shown[slot] = Some(hash);
    Ok(true)
}

fn spawn(cmd: &str) {
    let mut command = Command::new(crate::shell());
    command.arg("-c").arg(cmd).stdin(Stdio::null());
    // Своя группа процессов: Ctrl+C в терминале демона не убьёт запущенные программы.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);

    match command.spawn() {
        // Ждём в отдельном потоке, чтобы не копились зомби.
        Ok(mut child) => drop(thread::spawn(move || child.wait())),
        Err(e) => eprintln!("не удалось запустить «{cmd}»: {e}"),
    }
}

// ------------------------------------------------------------ панель или подделка

/// Проверка без железа: `VOIDPANEL_FAKE_PANEL=папка voidpanel run` рисует панель
/// в `папка/panel.png`, а нажимают через `voidpanel press N`.
const FAKE_PANEL: &str = "VOIDPANEL_FAKE_PANEL";

enum Device {
    Real(Panel),
    Fake(FakePanel),
}

impl Device {
    fn open() -> Result<Self> {
        match std::env::var_os(FAKE_PANEL) {
            Some(dir) => {
                let dir = PathBuf::from(dir);
                std::fs::create_dir_all(&dir)?;
                Ok(Device::Fake(FakePanel { dir, tiles: vec![None; SLOTS] }))
            }
            None => Panel::open().map(Device::Real),
        }
    }

    fn init(&mut self) -> Result<()> {
        match self {
            Device::Real(p) => p.init(),
            Device::Fake(_) => Ok(()),
        }
    }

    fn set_brightness(&mut self, percent: u8) -> Result<()> {
        match self {
            Device::Real(p) => p.set_brightness(percent),
            Device::Fake(_) => Ok(()),
        }
    }

    fn clear_all(&mut self) -> Result<()> {
        match self {
            Device::Real(p) => p.clear_all(),
            Device::Fake(f) => {
                f.tiles = vec![None; SLOTS];
                Ok(())
            }
        }
    }

    fn write_image(&mut self, target: Target, jpeg: &[u8]) -> Result<()> {
        match self {
            Device::Real(p) => p.write_image(target, jpeg),
            Device::Fake(f) => {
                f.tiles[target.slot()] = Some(jpeg.to_vec());
                Ok(())
            }
        }
    }

    fn flush(&mut self) -> Result<()> {
        match self {
            Device::Real(p) => p.flush(),
            Device::Fake(f) => f.save(),
        }
    }

    fn keep_alive(&mut self) -> Result<()> {
        match self {
            Device::Real(p) => p.keep_alive(),
            Device::Fake(_) => Ok(()),
        }
    }

    fn shutdown(&mut self) -> Result<()> {
        match self {
            Device::Real(p) => p.shutdown(),
            Device::Fake(_) => Ok(()),
        }
    }

    fn read_input(&mut self, timeout: Duration) -> Result<Option<Input>> {
        match self {
            Device::Real(p) => p.read_input(timeout),
            Device::Fake(_) => {
                thread::sleep(timeout);
                Ok(None)
            }
        }
    }
}

struct FakePanel {
    dir: PathBuf,
    tiles: Vec<Option<Vec<u8>>>,
}

impl FakePanel {
    /// Вся панель одной картинкой, как её видит человек.
    fn save(&self) -> Result<()> {
        const GAP: u32 = 8;
        let pitch = KEY_IMAGE_SIZE + GAP;
        let width = u32::from(COLS) * pitch + GAP + SIDE_IMAGE_SIZE + GAP;
        let mut sheet = image::RgbImage::from_pixel(width, 3 * pitch + GAP, image::Rgb([28, 28, 32]));
        for (slot, jpeg) in self.tiles.iter().enumerate() {
            let Some(jpeg) = jpeg else { continue };
            let img = crate::pages::decode_preview(jpeg)?;
            let (x, y) = match Target::from_slot(slot) {
                Target::Key(k) => (GAP + u32::from(k % COLS) * pitch, GAP + u32::from(k / COLS) * pitch),
                Target::Side(t) => (GAP + u32::from(COLS) * pitch, GAP + u32::from(t) * pitch + (KEY_IMAGE_SIZE - SIDE_IMAGE_SIZE) / 2),
            };
            image::imageops::replace(&mut sheet, &img, i64::from(x), i64::from(y));
        }
        // Через временный файл: смотрящий не увидит половину картинки.
        let tmp = self.dir.join("panel.tmp.png");
        sheet.save(&tmp)?;
        std::fs::rename(tmp, self.dir.join("panel.png"))?;
        Ok(())
    }
}
