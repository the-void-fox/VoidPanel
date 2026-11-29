//! Скрипты на Rhai: отвечают на нажатия, смену страниц, сон и таймеры; меняют вид кнопок,
//! переключают страницы, запускают команды.
//!
//! Скрипт — набор функций-обработчиков, все необязательны:
//!   `init()`          при загрузке и после каждого перечитывания конфига;
//!   `on_press(key)`   нажатие кнопки 0–14; вернуть `true` — нажатие «съедено»:
//!                     команда кнопки не выполнится, спящая панель не проснётся;
//!   `on_page(name)`   открылась страница;
//!   `on_sleep()`, `on_wake()`.
//! Состояние между вызовами — в `this` (таблица): `this.count += 1`.
//!
//! Скрипты выполняются в потоке демона, поэтому у каждого вызова предел операций:
//! бесконечный цикл обрывается ошибкой, а не вешает панель. Всё, что скрипт просит
//! сделать, копится в [`Action`], и демон выполняет это после вызова.
//!
//! Глобальные константы (`const ROW = [5, 6];` → `global::ROW` в функциях) Rhai заводит,
//! только выполняя верхний уровень скрипта. Поэтому скрипт целиком выполняется один раз,
//! при загрузке, а перед каждым вызовом — только объявления `const` и `let` верхнего уровня.

use std::{
    cell::RefCell,
    collections::HashSet,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use rhai::{AST, Array, CallFnOptions, Dynamic, Engine, EvalAltResult, FnPtr, INT, ImmutableString, Map, Scope, Stmt};

use crate::{
    config::{SpanConfig, TileConfig},
    panel::{KEY_COUNT, SLOTS},
};

/// Предел операций на один вызов: обычный обработчик тратит сотни.
const MAX_OPERATIONS: u64 = 1_000_000;
/// Сколько последних нажатий помнить для жестов.
const HISTORY: usize = 32;
/// Дольше `output()` команду не ждёт: всё это время панель стоит.
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_TIMERS: usize = 256;
/// Последние ошибки — для журнала и редактора.
const MAX_ERRORS: usize = 20;

/// Поля плитки, которые задают вид, — только их меняет `set()`.
pub const LOOK: &[&str] = &["image", "zoom", "offset", "recolor", "icon", "text", "size", "background", "foreground"];

/// Что скрипт попросил сделать.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Вид места на текущей странице: эти поля поверх плитки из конфига, `remove` — убрать.
    Set { slot: usize, look: toml::Table, remove: Vec<String> },
    /// Вернуть вид из конфига: место на текущей странице или всё на всех.
    Reset(Option<usize>),
    /// Текст на несколько мест, как у растяжки.
    Span(SpanConfig),
    Page(String),
    Sleep,
    Wake,
    Run(String),
}

#[derive(Debug, Clone)]
pub enum Event {
    Press(usize),
    Page(String),
    Sleep,
    Wake,
}

struct Timer {
    id: INT,
    at: Instant,
    script: usize,
    func: String,
    args: Vec<Dynamic>,
}

/// Общее для встроенных функций всех скриптов: что сейчас на панели и что попросили сделать.
#[derive(Default)]
struct Host {
    page: String,
    pages: Vec<String>,
    sleeping: bool,
    /// Последние нажатия, свежее — в конце.
    presses: Vec<(usize, Instant)>,
    actions: Vec<Action>,
    timers: Vec<Timer>,
    next_id: INT,
    /// Какой скрипт сейчас выполняется.
    current: usize,
    names: Vec<String>,
    /// Функции каждого скрипта: (имя, число параметров).
    handlers: Vec<HashSet<(String, usize)>>,
    rng: u64,
}

struct Script {
    name: String,
    /// Функции и только объявления верхнего уровня — для вызовов (см. начало файла).
    calls: AST,
    /// `this` в обработчиках.
    state: Dynamic,
}

pub struct Scripts {
    engine: Engine,
    host: Rc<RefCell<Host>>,
    scripts: Vec<Script>,
    errors: Vec<String>,
}

type Fallible<T> = Result<T, Box<EvalAltResult>>;

impl Scripts {
    /// Компилирует скрипты и запускает их `init()`. Скрипт с ошибкой пропускается —
    /// остальные и вся панель работают дальше.
    pub fn load(paths: &[PathBuf], pages: Vec<String>) -> Self {
        let sources = paths
            .iter()
            .map(|p| {
                let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
                (name, std::fs::read_to_string(p).map_err(|e| format!("{}: не читается: {e}", p.display())))
            })
            .collect();
        Self::from_sources(sources, pages)
    }

    fn from_sources(sources: Vec<(String, Result<String, String>)>, pages: Vec<String>) -> Self {
        let host = Rc::new(RefCell::new(Host { pages, next_id: 1, rng: seed(), ..Default::default() }));
        let mut me = Self { engine: engine(&host), host, scripts: Vec::new(), errors: Vec::new() };
        let mut loaded = Vec::new();
        for (name, source) in sources {
            let compiled = source.and_then(|src| me.engine.compile(&src).map_err(|e| format!("{name}: {e}")));
            match compiled {
                Ok(ast) => {
                    let handlers = ast.iter_functions().map(|f| (f.name.to_string(), f.params.len())).collect();
                    me.host.borrow_mut().handlers.push(handlers);
                    me.host.borrow_mut().names.push(name.clone());
                    loaded.push(ast.clone());
                    let declarations = ast.statements().iter().filter(|s| matches!(s, Stmt::Var(..))).cloned().collect::<Vec<_>>();
                    let calls = AST::new(declarations, ast.shared_lib().clone());
                    me.scripts.push(Script { name, calls, state: Dynamic::from_map(Map::new()) });
                }
                Err(e) => me.error(e),
            }
        }
        for (i, ast) in loaded.iter().enumerate() {
            // Весь скрипт (константы, разовые действия) — один раз, потом init().
            me.host.borrow_mut().current = i;
            if let Err(e) = me.engine.run_ast(ast) {
                let msg = format!("{}: {e}", me.scripts[i].name);
                me.error(msg);
                continue;
            }
            me.call(i, "init", Vec::new());
        }
        me
    }

    pub fn is_empty(&self) -> bool {
        self.scripts.is_empty()
    }

    pub fn names(&self) -> Vec<&str> {
        self.scripts.iter().map(|s| s.name.as_str()).collect()
    }

    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    fn error(&mut self, msg: String) {
        eprintln!("скрипт {msg}");
        self.errors.push(msg);
        if self.errors.len() > MAX_ERRORS {
            self.errors.remove(0);
        }
    }

    /// Что сейчас на панели — перед каждым вызовом скриптов.
    pub fn set_context(&self, page: &str, sleeping: bool) {
        let mut h = self.host.borrow_mut();
        h.page = page.to_string();
        h.sleeping = sleeping;
    }

    /// Нажатие — в историю для жестов (до вызова `on_press`, чтобы оно уже было там).
    pub fn record_press(&self, slot: usize, at: Instant) {
        let mut h = self.host.borrow_mut();
        h.presses.push((slot, at));
        if h.presses.len() > HISTORY {
            h.presses.remove(0);
        }
    }

    /// Раздаёт событие скриптам по порядку. Для нажатия `true` — кто-то его съел.
    pub fn handle(&mut self, event: Event) -> bool {
        let (name, args): (&str, Vec<Dynamic>) = match &event {
            Event::Press(slot) => ("on_press", vec![Dynamic::from_int(*slot as INT)]),
            Event::Page(page) => ("on_page", vec![Dynamic::from(page.clone())]),
            Event::Sleep => ("on_sleep", Vec::new()),
            Event::Wake => ("on_wake", Vec::new()),
        };
        for i in 0..self.scripts.len() {
            let result = self.call(i, name, args.clone());
            if matches!(event, Event::Press(_)) && result.is_some_and(|r| r.as_bool() == Ok(true)) {
                return true;
            }
        }
        false
    }

    pub fn take_actions(&self) -> Vec<Action> {
        std::mem::take(&mut self.host.borrow_mut().actions)
    }

    pub fn next_timer(&self) -> Option<Instant> {
        self.host.borrow().timers.iter().map(|t| t.at).min()
    }

    /// Вызывает функции таймеров, чьё время пришло.
    pub fn fire_timers(&mut self, now: Instant) {
        let mut due = Vec::new();
        {
            let mut h = self.host.borrow_mut();
            let mut i = 0;
            while i < h.timers.len() {
                if h.timers[i].at <= now {
                    due.push(h.timers.remove(i));
                } else {
                    i += 1;
                }
            }
        }
        due.sort_by_key(|t| t.at);
        for t in due {
            self.call(t.script, &t.func, t.args);
        }
    }

    /// Вызывает функцию скрипта, если она есть. Ошибка — в журнал, результат — `None`.
    fn call(&mut self, i: usize, name: &str, args: Vec<Dynamic>) -> Option<Dynamic> {
        {
            let mut h = self.host.borrow_mut();
            if !h.handlers[i].contains(&(name.to_string(), args.len())) {
                return None;
            }
            h.current = i;
        }
        let s = &mut self.scripts[i];
        // Объявления верхнего уровня — заново, ради констант (см. начало файла).
        let options = CallFnOptions::new().eval_ast(true).bind_this_ptr(&mut s.state);
        match self.engine.call_fn_with_options::<Dynamic>(options, &mut Scope::new(), &s.calls, name, args) {
            Ok(v) => Some(v),
            Err(e) => {
                let msg = format!("{}: {name}(): {e}", s.name);
                self.error(msg);
                None
            }
        }
    }
}

/// Пример из репозитория: котик, которого можно погладить.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub const EXAMPLE_CAT: &str = include_str!("../examples/cat.rhai");

/// Заготовка нового скрипта.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub const TEMPLATE: &str = "// Скрипт VoidPanel на Rhai. Справка — внизу раздела «Скрипты» и в README.\n\
\n\
fn on_press(key) {\n    \
    print(`нажата кнопка ${key}`);\n    \
    false   // true — «съесть» нажатие: команда кнопки не выполнится\n\
}\n";

/// Обработчики и сколько у них параметров — чтобы подсказать, если ошиблись.
const HANDLERS: &[(&str, usize, &str)] = &[
    ("init", 0, "fn init()"),
    ("on_press", 1, "fn on_press(key)"),
    ("on_page", 1, "fn on_page(name)"),
    ("on_sleep", 0, "fn on_sleep()"),
    ("on_wake", 0, "fn on_wake()"),
];

/// Проверка для редактора: синтаксис (ошибка) и подозрительное (предупреждения),
/// например `fn on_press()` без параметра — такую функцию демон не вызовет.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn check(source: &str) -> Result<Vec<String>, String> {
    let ast = Engine::new().compile(source).map_err(|e| e.to_string())?;
    let mut warnings = Vec::new();
    for f in ast.iter_functions() {
        if let Some((_, n, right)) = HANDLERS.iter().find(|(name, ..)| *name == f.name)
            && f.params.len() != *n
        {
            warnings.push(format!("{}: нужно {right} — с другими параметрами демон её не вызовет", f.name));
        }
    }
    Ok(warnings)
}

// ── Встроенные функции ───────────────────────────────────────────────────────

fn engine(host: &Rc<RefCell<Host>>) -> Engine {
    let mut e = Engine::new();
    e.set_max_operations(MAX_OPERATIONS);
    e.set_max_call_levels(48);
    e.set_max_expr_depths(64, 64);
    e.set_max_string_size(100_000);
    e.set_max_array_size(10_000);
    e.set_max_map_size(10_000);
    e.disable_symbol("eval");

    let h = host.clone();
    e.on_print(move |s| {
        let h = h.borrow();
        println!("[{}] {s}", h.names.get(h.current).map_or("скрипт", String::as_str));
    });
    let h = host.clone();
    e.on_debug(move |s, _, pos| {
        let h = h.borrow();
        println!("[{}:{pos}] {s}", h.names.get(h.current).map_or("скрипт", String::as_str));
    });

    // Каждой функции — своя ссылка на общее.
    macro_rules! with_host {
        ($name:literal, |$h:ident $(, $arg:ident : $ty:ty)*| $(-> $ret:ty)? $body:block) => {{
            let host = host.clone();
            e.register_fn($name, move |$($arg: $ty),*| $(-> $ret)? {
                #[allow(unused_mut)]
                let mut $h = host.borrow_mut();
                $body
            });
        }};
    }

    // Страницы и сон.
    with_host!("page", |h| -> ImmutableString { h.page.as_str().into() });
    with_host!("page", |h, name: ImmutableString| -> Fallible<()> {
        if !h.pages.iter().any(|p| p.as_str() == name.as_str()) {
            return Err(format!("page(): нет страницы «{name}»").into());
        }
        h.page = name.to_string();
        h.actions.push(Action::Page(name.to_string()));
        Ok(())
    });
    with_host!("sleeping", |h| -> bool { h.sleeping });
    with_host!("sleep", |h| {
        h.sleeping = true;
        h.actions.push(Action::Sleep);
    });
    with_host!("wake", |h| {
        h.sleeping = false;
        h.actions.push(Action::Wake);
    });

    // Команды.
    with_host!("run", |h, cmd: ImmutableString| { h.actions.push(Action::Run(cmd.to_string())) });
    with_host!("output", |h, cmd: ImmutableString| -> Fallible<ImmutableString> {
        // Пока команда работает, общее не держим.
        drop(h);
        crate::widgets::run_command(&cmd, OUTPUT_TIMEOUT).map(Into::into).map_err(|e| format!("output(): {e}").into())
    });

    // Вид кнопок.
    with_host!("set", |h, key: INT, look: Map| -> Fallible<()> {
        let slot = slot(key)?;
        let (look, remove) = look_table(&look)?;
        h.actions.push(Action::Set { slot, look, remove });
        Ok(())
    });
    with_host!("set", |h, key: INT, text: ImmutableString| -> Fallible<()> {
        let slot = slot(key)?;
        let look = toml::Table::from_iter([("text".to_string(), toml::Value::String(text.to_string()))]);
        h.actions.push(Action::Set { slot, look, remove: Vec::new() });
        Ok(())
    });
    with_host!("reset", |h| { h.actions.push(Action::Reset(None)) });
    with_host!("reset", |h, key: INT| -> Fallible<()> {
        h.actions.push(Action::Reset(Some(slot(key)?)));
        Ok(())
    });
    with_host!("span", |h, keys: Array, look: Map| -> Fallible<()> {
        h.actions.push(Action::Span(span_config(&keys, &look)?));
        Ok(())
    });
    with_host!("span", |h, keys: Array, text: ImmutableString| -> Fallible<()> {
        let look = Map::from_iter([("text".into(), Dynamic::from(text))]);
        h.actions.push(Action::Span(span_config(&keys, &look)?));
        Ok(())
    });

    // Таймеры.
    with_host!("after", |h, ms: INT, name: ImmutableString| -> Fallible<INT> { add_timer(&mut h, ms, name.to_string(), Vec::new()) });
    with_host!("after", |h, ms: INT, f: FnPtr| -> Fallible<INT> { add_timer(&mut h, ms, f.fn_name().to_string(), f.curry().to_vec()) });
    with_host!("cancel", |h, id: INT| { h.timers.retain(|t| t.id != id) });
    e.register_fn("cancel", |_: ()| {});

    // Жесты: по истории нажатий.
    with_host!("sequence", |h, keys: Array, ms: INT| -> Fallible<bool> { Ok(sequence(&h.presses, &slots(&keys)?, millis(ms))) });
    with_host!("swipe", |h, row: Array, n: INT, ms: INT| -> Fallible<bool> {
        Ok(swipe(&h.presses, &slots(&row)?, usize::try_from(n).unwrap_or(0), millis(ms)))
    });
    with_host!("taps", |h, key: INT, n: INT, ms: INT| -> Fallible<bool> {
        Ok(taps(&h.presses, slot(key)?, usize::try_from(n).unwrap_or(0), millis(ms)))
    });

    with_host!("random", |h, n: INT| -> INT {
        // xorshift64*: случайности хватит на «какую мордочку показать».
        h.rng ^= h.rng >> 12;
        h.rng ^= h.rng << 25;
        h.rng ^= h.rng >> 27;
        let r = h.rng.wrapping_mul(0x2545_F491_4F6C_DD1D);
        if n <= 0 { 0 } else { (r % n as u64) as INT }
    });
    e
}

fn seed() -> u64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (t.as_nanos() as u64) | 1
}

fn millis(ms: INT) -> Duration {
    Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

/// Номер места: кнопки 0–14, плитки экранчика 15–17.
fn slot(key: INT) -> Fallible<usize> {
    match usize::try_from(key) {
        Ok(s) if s < SLOTS => Ok(s),
        _ => Err(format!("места {key} нет: кнопки 0–{}, экранчик {}–{}", KEY_COUNT - 1, KEY_COUNT, SLOTS - 1).into()),
    }
}

fn slots(keys: &Array) -> Fallible<Vec<usize>> {
    keys.iter().map(|k| slot(k.as_int().map_err(|_| format!("ожидается номер места, а не {}", k.type_name()))?)).collect()
}

fn add_timer(h: &mut Host, ms: INT, func: String, args: Vec<Dynamic>) -> Fallible<INT> {
    if ms < 0 {
        return Err("after(): время не может быть отрицательным".into());
    }
    if !h.handlers[h.current].contains(&(func.clone(), args.len())) {
        return Err(format!("after(): в скрипте нет функции {func}() — её и вызовет таймер").into());
    }
    if h.timers.len() >= MAX_TIMERS {
        return Err(format!("after(): больше {MAX_TIMERS} таймеров сразу — похоже на ошибку").into());
    }
    let id = h.next_id;
    h.next_id += 1;
    let script = h.current;
    h.timers.push(Timer { id, at: Instant::now() + millis(ms), script, func, args });
    Ok(id)
}

/// Значение из скрипта — в TOML, чтобы разобрать его тем же кодом, что и конфиг.
/// `()` значит «нет значения» (`None`).
fn to_toml(d: &Dynamic) -> Result<Option<toml::Value>, String> {
    use toml::Value as V;
    if d.is_unit() {
        return Ok(None);
    }
    if let Ok(b) = d.as_bool() {
        return Ok(Some(V::Boolean(b)));
    }
    if let Ok(i) = d.as_int() {
        return Ok(Some(V::Integer(i)));
    }
    if let Ok(f) = d.as_float() {
        return Ok(Some(V::Float(f)));
    }
    if let Ok(c) = d.as_char() {
        return Ok(Some(V::String(c.to_string())));
    }
    if d.is_string() {
        return Ok(Some(V::String(d.clone().into_string().unwrap_or_default())));
    }
    if d.is_array() {
        let items = d.clone().into_array().unwrap_or_default();
        let values = items.iter().map(|v| to_toml(v)?.ok_or_else(|| "в списке не может быть ()".to_string())).collect::<Result<_, _>>()?;
        return Ok(Some(V::Array(values)));
    }
    if let Some(map) = d.clone().try_cast::<Map>() {
        let mut table = toml::Table::new();
        for (k, v) in &map {
            if let Some(v) = to_toml(v)? {
                table.insert(k.to_string(), v);
            }
        }
        return Ok(Some(V::Table(table)));
    }
    Err(format!("значение типа {} здесь не подходит", d.type_name()))
}

/// Таблица из `set()`: только поля вида, значения — как в конфиге.
fn look_table(look: &Map) -> Fallible<(toml::Table, Vec<String>)> {
    let mut table = toml::Table::new();
    let mut remove = Vec::new();
    for (k, v) in look {
        let k = k.to_string();
        if !LOOK.contains(&k.as_str()) {
            return Err(format!("set(): поля «{k}» нет — можно {}; нажатия обрабатывай в on_press", LOOK.join(", ")).into());
        }
        match to_toml(v).map_err(|e| format!("set(): {k}: {e}"))? {
            Some(v) => {
                table.insert(k, v);
            }
            None => remove.push(k),
        }
    }
    let check: Result<TileConfig, _> = table.clone().try_into();
    check.map_err(|e| format!("set(): {}", one_line(&e.to_string())))?;
    Ok((table, remove))
}

/// Растяжка из `span()`: места — первым аргументом, остальное — как в конфиге.
fn span_config(keys: &Array, look: &Map) -> Fallible<SpanConfig> {
    let slots = slots(keys)?;
    let keys = usize::from(KEY_COUNT);
    let side = slots.iter().all(|&s| s >= keys);
    if !side && slots.iter().any(|&s| s >= keys) {
        return Err("span(): места — либо кнопки, либо экранчик, не вперемешку".into());
    }
    let mut table = toml::Table::new();
    for (k, v) in look {
        if !["text", "delays", "size", "background", "foreground"].contains(&k.as_str()) {
            return Err(format!("span(): поля «{k}» нет — можно text, delays, size, background, foreground").into());
        }
        if let Some(v) = to_toml(v).map_err(|e| format!("span(): {k}: {e}"))? {
            table.insert(k.to_string(), v);
        }
    }
    let numbers = slots.iter().map(|&s| toml::Value::Integer((if side { s - keys } else { s }) as i64)).collect();
    table.insert(if side { "side" } else { "keys" }.into(), toml::Value::Array(numbers));
    let span: SpanConfig = table.try_into().map_err(|e: toml::de::Error| format!("span(): {}", one_line(&e.to_string())))?;
    span.check_shape().map_err(|e| format!("span(): {e:#}"))?;
    Ok(span)
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ── Жесты ────────────────────────────────────────────────────────────────────

/// Последние нажатия — ровно `keys` по порядку, и уложились во `within`.
fn sequence(history: &[(usize, Instant)], keys: &[usize], within: Duration) -> bool {
    if keys.is_empty() || history.len() < keys.len() {
        return false;
    }
    let tail = &history[history.len() - keys.len()..];
    tail.iter().map(|(k, _)| *k).eq(keys.iter().copied()) && tail[tail.len() - 1].1 - tail[0].1 <= within
}

/// Последние `n` нажатий идут подряд по ряду `row` — в любую сторону, без пропусков —
/// и уложились во `within`. Так «гладят»: провёл пальцем по кнопкам.
fn swipe(history: &[(usize, Instant)], row: &[usize], n: usize, within: Duration) -> bool {
    if n < 2 || history.len() < n {
        return false;
    }
    let tail = &history[history.len() - n..];
    let Some(pos) = tail.iter().map(|(k, _)| row.iter().position(|r| r == k)).collect::<Option<Vec<_>>>() else { return false };
    let step = pos[1] as isize - pos[0] as isize;
    step.abs() == 1 && pos.windows(2).all(|w| w[1] as isize - w[0] as isize == step) && tail[n - 1].1 - tail[0].1 <= within
}

/// Последние `n` нажатий — все по `key`, уложились во `within` (двойное, тройное нажатие).
fn taps(history: &[(usize, Instant)], key: usize, n: usize, within: Duration) -> bool {
    if n == 0 || history.len() < n {
        return false;
    }
    let tail = &history[history.len() - n..];
    tail.iter().all(|(k, _)| *k == key) && tail[n - 1].1 - tail[0].1 <= within
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scripts(src: &str) -> Scripts {
        let s = Scripts::from_sources(vec![("test.rhai".into(), Ok(src.into()))], vec!["main".into(), "sleep".into()]);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
        s
    }

    fn press(s: &mut Scripts, key: usize) -> bool {
        s.record_press(key, Instant::now());
        s.handle(Event::Press(key))
    }

    #[test]
    fn state_constants_and_consuming() {
        let mut s = scripts(
            r#"
            const MINE = [5, 6];
            fn init() { this.count = 0; }
            fn on_press(key) {
                if !global::MINE.contains(key) { return false; }
                this.count += 1;
                set(key, `${this.count}`);
                true
            }
            "#,
        );
        assert!(press(&mut s, 5));
        assert!(press(&mut s, 6));
        assert!(!press(&mut s, 7));
        let actions = s.take_actions();
        assert_eq!(actions.len(), 2);
        assert!(matches!(&actions[1], Action::Set { slot: 6, look, .. } if look["text"].as_str() == Some("2")));
    }

    #[test]
    fn look_and_span_are_checked_like_config() {
        let mut s = scripts(
            r##"
            fn on_press(key) {
                if key == 0 { set(0, #{ text: "a", background: "#ff0000", icon: () }); }
                if key == 1 { set(1, #{ command: "rm" }); }
                if key == 2 { set(2, #{ background: "красный" }); }
                if key == 3 { span([5, 6, 7], #{ text: ["a b c", "d e f"], delays: [1, 0.5] }); }
                if key == 4 { span([5, 6], "один"); }
                true
            }
            "##,
        );
        for k in 0..5 {
            press(&mut s, k);
        }
        let actions = s.take_actions();
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert!(matches!(&actions[0], Action::Set { slot: 0, remove, .. } if remove == &["icon"]));
        assert!(matches!(&actions[1], Action::Span(span) if span.keys == [5, 6, 7]));
        let errors = s.errors().join("\n");
        assert!(errors.contains("поля «command» нет"), "{errors}");
        assert!(errors.contains("красный"), "{errors}");
        assert!(errors.contains("частей через пробел 1, а мест 2"), "{errors}");
    }

    /// Скрипт может двигать и перекрашивать картинку — поля те же, что в конфиге.
    #[test]
    fn set_accepts_image_placement() {
        let mut s = scripts(
            r#"
            fn on_press(key) {
                if key == 0 { set(0, #{ zoom: 1.5, offset: [0, -5], recolor: "tint" }); }
                if key == 1 { set(1, #{ recolor: "радуга" }); }
                true
            }
            "#,
        );
        press(&mut s, 0);
        press(&mut s, 1);
        let actions = s.take_actions();
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert!(s.errors()[0].contains("радуга"), "{:?}", s.errors());
    }

    #[test]
    fn timers_fire_named_functions_and_closures() {
        let mut s = scripts(
            r#"
            fn init() { this.n = 0; }
            fn on_press(key) {
                if key == 0 { after(0, "tick"); }
                if key == 1 { let x = 41; after(0, || set(3, `${x + 1}`)); }
                if key == 2 { let id = after(0, "tick"); cancel(id); cancel(()); }
                if key == 9 { after(0, "nope"); }
                true
            }
            fn tick() { this.n += 1; set(1, `${this.n}`); }
            "#,
        );
        for k in [0, 1, 2, 0, 9] {
            press(&mut s, k);
        }
        assert!(s.errors().iter().any(|e| e.contains("нет функции nope()")), "{:?}", s.errors());
        assert!(s.next_timer().is_some());
        s.fire_timers(Instant::now());
        assert!(s.next_timer().is_none());
        let texts: Vec<String> = s
            .take_actions()
            .into_iter()
            .filter_map(|a| match a {
                Action::Set { look, .. } => look["text"].as_str().map(String::from),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["1", "42", "2"]);
    }

    /// Разовое действие в начале скрипта срабатывает один раз, а не перед каждым вызовом.
    #[test]
    fn top_level_runs_once() {
        let mut s = scripts(
            r#"
            const KEY = 4;
            set(global::KEY, "старт");
            fn on_press(key) { set(global::KEY, "нажали"); true }
            "#,
        );
        press(&mut s, 0);
        press(&mut s, 1);
        let texts: Vec<String> = s
            .take_actions()
            .into_iter()
            .filter_map(|a| match a {
                Action::Set { slot: 4, look, .. } => look["text"].as_str().map(String::from),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["старт", "нажали", "нажали"]);
    }

    #[test]
    fn runaway_loop_is_stopped() {
        let mut s = scripts("fn on_press(key) { loop { } }");
        assert!(!press(&mut s, 0));
        assert!(s.errors()[0].contains("on_press()"), "{:?}", s.errors());
    }

    #[test]
    fn pages_and_sleep() {
        let mut s = scripts(
            r#"
            fn on_press(key) {
                if key == 0 { page("nope"); }
                if key == 1 && page() == "main" && !sleeping() { page("sleep"); sleep(); }
                true
            }
            fn on_wake() { run("echo проснулась"); }
            "#,
        );
        s.set_context("main", false);
        press(&mut s, 0);
        press(&mut s, 1);
        s.handle(Event::Wake);
        assert_eq!(s.take_actions(), [Action::Page("sleep".into()), Action::Sleep, Action::Run("echo проснулась".into())]);
        assert!(s.errors()[0].contains("нет страницы «nope»"));
    }

    #[test]
    fn broken_script_is_reported_and_skipped() {
        let s = Scripts::from_sources(vec![("bad.rhai".into(), Ok("fn on_press(key) { ".into())), ("gone.rhai".into(), Err("gone.rhai: не читается".into()))], vec![]);
        assert!(s.is_empty());
        assert_eq!(s.errors().len(), 2);
        assert!(s.errors()[0].starts_with("bad.rhai: "));
    }

    #[test]
    fn gestures() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let h = vec![(1, at(0)), (5, at(100)), (6, at(200)), (7, at(300)), (8, at(400))];
        let row = [5, 6, 7, 8, 9];
        assert!(swipe(&h, &row, 4, Duration::from_millis(500)));
        assert!(swipe(&h, &row, 3, Duration::from_millis(200)));
        assert!(!swipe(&h, &row, 4, Duration::from_millis(250)));
        assert!(!swipe(&h, &row, 5, Duration::from_secs(5)));
        let back = vec![(9, at(0)), (8, at(100)), (7, at(200))];
        assert!(swipe(&back, &row, 3, Duration::from_secs(1)));
        let zigzag = vec![(5, at(0)), (6, at(100)), (5, at(200))];
        assert!(!swipe(&zigzag, &row, 3, Duration::from_secs(1)));
        assert!(sequence(&h, &[6, 7, 8], Duration::from_millis(200)));
        assert!(!sequence(&h, &[7, 6, 8], Duration::from_secs(1)));
        let double = vec![(3, at(0)), (3, at(150))];
        assert!(taps(&double, 3, 2, Duration::from_millis(300)));
        assert!(!taps(&double, 3, 3, Duration::from_millis(300)));
    }

    #[test]
    fn editor_check() {
        assert!(check("fn on_press(key) { true }").unwrap().is_empty());
        assert!(check("fn on_press() { true }").unwrap()[0].contains("fn on_press(key)"));
        assert!(check("fn on_press(key) {").unwrap_err().contains("line 1"));
        assert!(check(TEMPLATE).unwrap().is_empty());
        assert!(check(EXAMPLE_CAT).unwrap().is_empty());
    }

    /// Пример из репозитория компилируется, и котика можно погладить.
    #[test]
    fn cat_example_purrs() {
        let mut s = Scripts::from_sources(
            vec![("cat.rhai".into(), Ok(include_str!("../examples/cat.rhai").into()))],
            vec!["main".into(), "sleep".into()],
        );
        assert!(s.errors().is_empty(), "{:?}", s.errors());
        s.set_context("sleep", true);
        // Не котик — обычное поведение.
        assert!(!press(&mut s, 0));
        // Провели по котику — нажатия съедены, котик мурлычет.
        for k in [5, 6, 7] {
            assert!(press(&mut s, k));
        }
        let actions = s.take_actions();
        assert!(actions.iter().any(|a| matches!(a, Action::Span(_))), "{actions:?}");
        // Одиночное нажатие будит — но не сразу: вдруг это начало поглаживания.
        std::thread::sleep(Duration::from_millis(5));
        s.fire_timers(Instant::now() + Duration::from_secs(10));
        let later = s.take_actions();
        assert!(later.contains(&Action::Reset(None)), "{later:?}");
    }
}
