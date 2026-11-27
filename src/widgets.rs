//! Виджеты: откуда берутся значения (часы, CPU, RAM, температура, GPU, вывод команды),
//! подстановка их в текст и условия, по которым плитка меняет вид.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use chrono::{Local, Locale, Timelike};

/// Откуда виджет берёт значение.
pub enum Source {
    Clock { format: String, locale: Locale },
    Cpu,
    Ram,
    Temp { sensor: Option<String> },
    Gpu,
    Command { run: String, timeout: Duration },
}

/// Значение для подстановки в текст.
pub enum Var {
    /// Число и сколько знаков после запятой показывать по умолчанию.
    Num(f64, usize),
    Text(String),
}

/// Снимок виджета: число для условий и полосы + переменные для текста.
pub struct Reading {
    pub number: Option<f64>,
    pub vars: Vec<(&'static str, Var)>,
}

impl Reading {
    /// Пока значения ещё нет.
    pub fn placeholder() -> Self {
        Self { number: None, vars: vec![("value", Var::Text("…".into()))] }
    }

    fn failed() -> Self {
        Self { number: None, vars: vec![("value", Var::Text("—".into()))] }
    }

    fn num(value: f64, precision: usize) -> Self {
        Self { number: Some(value), vars: vec![("value", Var::Num(value, precision))] }
    }

    fn var(&self, name: &str) -> Option<&Var> {
        self.vars.iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    /// `{value}`, `{value:.1}`, `{used}`… → значения. `{{` и `}}` — сами скобки.
    /// Неизвестное имя остаётся как есть, чтобы опечатку было видно на плитке.
    pub fn fill(&self, template: &str) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(i) = rest.find(['{', '}']) {
            out.push_str(&rest[..i]);
            let tail = &rest[i..];
            if tail.starts_with("{{") || tail.starts_with("}}") {
                out.push_str(&tail[..1]);
                rest = &tail[2..];
                continue;
            }
            let Some(end) = tail.find('}').filter(|_| tail.starts_with('{')) else {
                out.push_str(&tail[..1]);
                rest = &tail[1..];
                continue;
            };
            let spec = &tail[1..end];
            let (name, precision) = match spec.split_once(":.") {
                Some((n, p)) => (n, p.parse::<usize>().ok()),
                None => (spec, None),
            };
            match self.var(name) {
                Some(Var::Num(v, default)) => out.push_str(&format!("{:.*}", precision.unwrap_or(*default), v)),
                Some(Var::Text(t)) => out.push_str(t),
                None => out.push_str(&tail[..=end]),
            }
            rest = &tail[end + 1..];
        }
        out.push_str(rest);
        out
    }

    fn value_text(&self) -> String {
        self.fill("{value}")
    }
}

/// Условие правила: `from` ≤ значение < `to`, или текст/число равно `equals`.
/// Если `from` > `to`, диапазон «через ноль»: например, с 22:00 до 06:00.
#[derive(Debug, Clone, Default)]
pub struct Condition {
    pub from: Option<f64>,
    pub to: Option<f64>,
    pub equals: Option<String>,
}

impl Condition {
    pub fn matches(&self, r: &Reading) -> bool {
        if let Some(expected) = &self.equals {
            let ok = match (r.number, expected.parse::<f64>()) {
                (Some(n), Ok(e)) => (n - e).abs() < 1e-9,
                _ => r.value_text().trim() == expected.trim(),
            };
            if !ok {
                return false;
            }
        }
        if self.from.is_none() && self.to.is_none() {
            return true;
        }
        let Some(v) = r.number else { return false };
        match (self.from, self.to) {
            (Some(a), Some(b)) if a > b => v >= a || v < b,
            (a, b) => a.is_none_or(|a| v >= a) && b.is_none_or(|b| v < b),
        }
    }
}

/// Источники, которые читаются мгновенно (всё, кроме команд).
pub struct Sensors {
    cpu_prev: Option<(u64, u64)>,
    cpu_cached: Option<(Instant, f64)>,
}

impl Sensors {
    pub fn new() -> Self {
        // Первый замер CPU — точка отсчёта, чтобы следующий показал загрузку «сейчас», а не с загрузки системы.
        Self { cpu_prev: cpu_times(), cpu_cached: None }
    }

    pub fn read(&mut self, source: &Source) -> Reading {
        let reading = match source {
            Source::Clock { format, locale } => Some(clock(format, *locale)),
            Source::Cpu => self.cpu().map(|v| Reading::num(v, 0)),
            Source::Ram => ram(),
            Source::Temp { sensor } => temperature(sensor.as_deref()).map(|v| Reading::num(v, 0)),
            Source::Gpu => gpu_busy().map(|v| Reading::num(v, 0)),
            Source::Command { .. } => None,
        };
        reading.unwrap_or_else(Reading::failed)
    }

    /// Загрузка CPU в %. Несколько плиток с CPU делят один замер.
    fn cpu(&mut self) -> Option<f64> {
        if let Some((at, v)) = self.cpu_cached
            && at.elapsed() < Duration::from_millis(500)
        {
            return Some(v);
        }
        let now = cpu_times()?;
        let (idle0, total0) = self.cpu_prev.replace(now)?;
        let (idle, total) = (now.0.saturating_sub(idle0), now.1.saturating_sub(total0));
        let v = if total == 0 { 0.0 } else { 100.0 * (1.0 - idle as f64 / total as f64) };
        self.cpu_cached = Some((Instant::now(), v));
        Some(v)
    }
}

/// Часы: текст по формату strftime, число — минуты с полуночи (для условий вроде `from = "22:00"`).
fn clock(format: &str, locale: Locale) -> Reading {
    let now = Local::now();
    let minutes = f64::from(now.hour() * 60 + now.minute()) + f64::from(now.second()) / 60.0;
    let text = now.format_localized(format, locale).to_string();
    Reading { number: Some(minutes), vars: vec![("value", Var::Text(text))] }
}

/// (простой, всего) в тиках из первой строки /proc/stat.
fn cpu_times() -> Option<(u64, u64)> {
    let stat = fs::read_to_string("/proc/stat").ok()?;
    let fields: Vec<u64> = stat.lines().next()?.split_whitespace().skip(1).filter_map(|f| f.parse().ok()).collect();
    // user nice system idle iowait irq softirq steal (guest уже учтён в user)
    let total = fields.iter().take(8).sum();
    let idle = fields.get(3)? + fields.get(4).copied().unwrap_or(0);
    Some((idle, total))
}

fn ram() -> Option<Reading> {
    let info = fs::read_to_string("/proc/meminfo").ok()?;
    let field = |name: &str| -> Option<f64> {
        let line = info.lines().find(|l| l.starts_with(name))?;
        line.split_whitespace().nth(1)?.parse::<f64>().ok()
    };
    let (total, available) = (field("MemTotal:")?, field("MemAvailable:")?);
    let gib = |kib: f64| kib / 1024.0 / 1024.0;
    let used = total - available;
    let pct = 100.0 * used / total;
    Some(Reading {
        number: Some(pct),
        vars: vec![("value", Var::Num(pct, 0)), ("used", Var::Num(gib(used), 1)), ("total", Var::Num(gib(total), 1))],
    })
}

/// Температура в °C. `sensor`: имя hwmon (`coretemp`, `amdgpu`, `nvme`…) или `имя/метка`
/// (`amdgpu/junction`). Без него — первый найденный датчик процессора.
fn temperature(sensor: Option<&str>) -> Option<f64> {
    const CPU_SENSORS: [&str; 5] = ["coretemp", "k10temp", "zenpower", "cpu_thermal", "acpitz"];
    let (name, label) = match sensor {
        Some(s) => match s.split_once('/') {
            Some((n, l)) => (Some(n), Some(l)),
            None => (Some(s), None),
        },
        None => (None, None),
    };
    let hwmons: Vec<(String, PathBuf)> = fs::read_dir("/sys/class/hwmon")
        .ok()?
        .flatten()
        .filter_map(|e| Some((fs::read_to_string(e.path().join("name")).ok()?.trim().to_string(), e.path())))
        .collect();
    let dir = match name {
        Some(n) => hwmons.iter().find(|(hn, _)| hn == n).map(|(_, p)| p),
        None => CPU_SENSORS.iter().find_map(|c| hwmons.iter().find(|(hn, _)| hn == c).map(|(_, p)| p)),
    }?;
    let input = match label {
        None => dir.join("temp1_input"),
        Some(l) => find_labelled_input(dir, l)?,
    };
    Some(fs::read_to_string(input).ok()?.trim().parse::<f64>().ok()? / 1000.0)
}

/// Все датчики температуры: `имя` (первый датчик устройства) и `имя/метка` — для выбора в редакторе.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn temperature_sensors() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(dirs) = fs::read_dir("/sys/class/hwmon") else { return out };
    let mut dirs: Vec<_> = dirs.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        let Ok(name) = fs::read_to_string(dir.join("name")) else { continue };
        let name = name.trim();
        if !dir.join("temp1_input").exists() && find_any_temp(&dir).is_none() {
            continue;
        }
        if !out.iter().any(|s: &String| s == name) {
            out.push(name.to_string());
        }
        let Ok(files) = fs::read_dir(&dir) else { continue };
        let mut labels: Vec<String> = files
            .flatten()
            .filter_map(|e| {
                let f = e.file_name().into_string().ok()?;
                f.strip_prefix("temp")?.strip_suffix("_label")?;
                Some(fs::read_to_string(e.path()).ok()?.trim().to_string())
            })
            .collect();
        labels.sort();
        out.extend(labels.into_iter().map(|l| format!("{name}/{l}")));
    }
    out
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
fn find_any_temp(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.file_name().and_then(|f| f.to_str()).is_some_and(|f| f.starts_with("temp") && f.ends_with("_input"))
    })
}

fn find_labelled_input(dir: &Path, label: &str) -> Option<PathBuf> {
    fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        let name = e.file_name().into_string().ok()?;
        let prefix = name.strip_suffix("_label")?;
        let text = fs::read_to_string(e.path()).ok()?;
        text.trim().eq_ignore_ascii_case(label).then(|| dir.join(format!("{prefix}_input")))
    })
}

/// Загрузка видеокарты AMD в % (sysfs `gpu_busy_percent`).
fn gpu_busy() -> Option<f64> {
    fs::read_dir("/sys/class/drm").ok()?.flatten().find_map(|e| {
        let text = fs::read_to_string(e.path().join("device/gpu_busy_percent")).ok()?;
        text.trim().parse::<f64>().ok()
    })
}

/// Снимок по выводу команды: текст как есть, число — если вывод начинается с числа («42%», «-3.5°»).
pub fn command_reading(result: Result<String, String>) -> Reading {
    match result {
        Ok(out) => {
            let number = leading_number(&out);
            Reading { number, vars: vec![("value", Var::Text(out))] }
        }
        Err(e) => {
            eprintln!("виджет-команда: {e}");
            Reading::failed()
        }
    }
}

fn leading_number(s: &str) -> Option<f64> {
    let s = s.trim_start();
    let end = s
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (i == 0 && (c == '-' || c == '+'))))
        .map_or(s.len(), |(i, _)| i);
    s[..end].parse().ok()
}

/// Запускает команду виджета и ждёт вывод не дольше `timeout`. Вызывать не из потока панели.
pub fn run_command(cmd: &str, timeout: Duration) -> Result<String, String> {
    let mut command = Command::new(crate::shell());
    command.arg("-c").arg(cmd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(|e| format!("«{cmd}»: {e}"))?;

    // Читаем вывод в отдельных потоках, иначе болтливая команда заблокируется на полном буфере.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut s = String::new();
            if let Some(mut p) = pipe {
                p.read_to_string(&mut s).ok();
            }
            s
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                child.kill().ok();
                child.wait().ok();
                return Err(format!("«{cmd}» не уложилась в {} с", timeout.as_secs()));
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("«{cmd}»: {e}")),
        }
    };
    let stdout = out.join().unwrap_or_default();
    if status.success() {
        // Плитка маленькая — больше пары сотен символов всё равно не поместится.
        Ok(stdout.trim().chars().take(200).collect())
    } else {
        let stderr = err.join().unwrap_or_default();
        let reason = stderr.lines().next().unwrap_or("").trim().to_string();
        Err(format!("«{cmd}»: {status} {reason}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(v: f64) -> Reading {
        Reading {
            number: Some(v),
            vars: vec![("value", Var::Num(v, 0)), ("used", Var::Num(3.14159, 1))],
        }
    }

    #[test]
    fn fill_substitutes_and_escapes() {
        let r = reading(42.6);
        assert_eq!(r.fill("CPU {value}%"), "CPU 43%");
        assert_eq!(r.fill("{value:.2} / {used}"), "42.60 / 3.1");
        assert_eq!(r.fill("{{literal}} {nope}"), "{literal} {nope}");
        assert_eq!(r.fill("broken { brace"), "broken { brace");
    }

    #[test]
    fn condition_ranges() {
        let c = Condition { from: Some(70.0), to: None, equals: None };
        assert!(c.matches(&reading(70.0)) && c.matches(&reading(90.0)) && !c.matches(&reading(69.9)));
        let c = Condition { from: Some(40.0), to: Some(70.0), equals: None };
        assert!(c.matches(&reading(40.0)) && !c.matches(&reading(70.0)));
        // через полночь: с 22:00 (1320) до 06:00 (360)
        let night = Condition { from: Some(1320.0), to: Some(360.0), equals: None };
        assert!(night.matches(&reading(23.0 * 60.0)) && night.matches(&reading(60.0)) && !night.matches(&reading(12.0 * 60.0)));
        assert!(Condition::default().matches(&reading(1.0)), "пустое условие — «иначе»");
    }

    #[test]
    fn condition_equals_text_and_number() {
        let text = Reading { number: None, vars: vec![("value", Var::Text("Playing".into()))] };
        assert!(Condition { equals: Some("Playing".into()), ..Default::default() }.matches(&text));
        assert!(!Condition { equals: Some("Paused".into()), ..Default::default() }.matches(&text));
        assert!(Condition { equals: Some("42".into()), ..Default::default() }.matches(&reading(42.0)));
    }

    #[test]
    fn leading_numbers() {
        assert_eq!(leading_number("42%"), Some(42.0));
        assert_eq!(leading_number(" -3.5°C"), Some(-3.5));
        assert_eq!(leading_number("Playing"), None);
    }
}
