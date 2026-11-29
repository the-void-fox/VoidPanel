//! Управление работающим демоном через Unix-сокет: одна строка запроса — одна строка ответа.
//!
//! `page <имя>` — переключить страницу, `sleep` / `wake` — сон, `reload` — перечитать конфиг,
//! `press <N>` — как будто нажали кнопку N (проверить скрипты и команды без панели),
//! `status` — состояние (`panel=yes page=main sleeping=no`), `ping` — жив ли демон,
//! `script-errors` — последние ошибки скриптов через табуляцию.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    sync::mpsc::{self, Sender},
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};

use crate::daemon::Event;

pub enum Request {
    Status,
    Page(String),
    Sleep,
    Wake,
    Reload,
    Press(u8),
    ScriptErrors,
}

/// Запрос вместе с каналом для ответа: `Ok` — текст для пользователя, `Err` — ошибка.
pub struct Envelope {
    pub request: Request,
    pub reply: Sender<Result<String, String>>,
}

pub fn socket_path() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir).join("voidpanel.sock"),
        None => std::env::temp_dir().join(format!("voidpanel-{}.sock", current_uid())),
    }
}

/// uid из /proc без libc; на крайний случай — имя пользователя.
fn current_uid() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("Uid:")).map(|l| l.split_whitespace().next().unwrap_or("").to_string()))
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_default()
}

/// Есть ли уже работающий демон.
pub fn daemon_running() -> bool {
    send("ping").is_ok()
}

/// Поднимает сокет и поток, который передаёт запросы в `tx`.
/// Возвращает путь, чтобы удалить файл при выходе.
pub fn serve(tx: Sender<Event>) -> Result<PathBuf> {
    let path = socket_path();
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            bail!("демон уже запущен ({})", path.display());
        }
        // Остался от упавшего процесса.
        std::fs::remove_file(&path).ok();
    }
    let listener = UnixListener::bind(&path).with_context(|| format!("не удалось создать {}", path.display()))?;

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Err(e) = handle(stream, &tx) {
                eprintln!("управление: {e:#}");
            }
        }
    });
    Ok(path)
}

fn handle(stream: UnixStream, tx: &Sender<Event>) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line)? == 0 {
        return Ok(()); // подключились и ушли, не спросив
    }
    let mut words = line.split_whitespace();

    let request = match (words.next(), words.next()) {
        (Some("ping"), None) => return answer(&stream, Ok("pong".into())),
        (Some("page"), Some(name)) => Request::Page(name.to_string()),
        (Some("reload"), None) => Request::Reload,
        (Some("status"), None) => Request::Status,
        (Some("sleep"), None) => Request::Sleep,
        (Some("wake"), None) => Request::Wake,
        (Some("script-errors"), None) => Request::ScriptErrors,
        (Some("press"), Some(n)) => match n.parse() {
            Ok(n) => Request::Press(n),
            Err(_) => return answer(&stream, Err(format!("press: «{n}» — не номер кнопки"))),
        },
        _ => return answer(&stream, Err(format!("непонятная команда: {}", line.trim()))),
    };

    let (reply, rx) = mpsc::channel();
    tx.send(Event::Control(Envelope { request, reply })).context("демон завершается")?;
    // Перезагрузка с крупными GIF может занять пару секунд.
    let result = rx.recv_timeout(Duration::from_secs(30)).unwrap_or_else(|_| Err("демон не ответил".into()));
    answer(&stream, result)
}

fn answer(mut stream: &UnixStream, result: Result<String, String>) -> Result<()> {
    let line = match result {
        Ok(msg) => format!("ok {msg}\n"),
        Err(msg) => format!("error {msg}\n"),
    };
    stream.write_all(line.as_bytes())?;
    Ok(())
}

/// Клиент: отправляет команду демону и возвращает его ответ.
pub fn send(command: &str) -> Result<String> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path)
        .with_context(|| format!("демон не запущен (нет {})", path.display()))?;
    stream.write_all(format!("{command}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    match line.trim_end().split_once(' ').unwrap_or((line.trim_end(), "")) {
        ("ok", msg) => Ok(msg.to_string()),
        ("error", msg) => bail!("{msg}"),
        _ => bail!("странный ответ демона: {line:?}"),
    }
}
