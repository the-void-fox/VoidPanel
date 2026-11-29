//! Правки конфига, которые делает редактор: плитки, растяжки, страницы и история
//! (Ctrl+Z). Здесь нет egui — только данные, поэтому всё это покрыто тестами.

use std::time::{Duration, Instant};

use crate::{
    config::{Config, OneOrMany, PageConfig, SpanConfig, TileConfig},
    panel::Target,
};

// ── Плитки ───────────────────────────────────────────────────────────────────

fn tile_key(target: Target) -> (bool, String) {
    match target {
        Target::Key(k) => (false, k.to_string()),
        Target::Side(t) => (true, t.to_string()),
    }
}

pub fn tile_get(page: &PageConfig, target: Target) -> Option<&TileConfig> {
    let (side, k) = tile_key(target);
    if side { page.side.get(&k) } else { page.key.get(&k) }
}

pub fn tile_remove(page: &mut PageConfig, target: Target) -> Option<TileConfig> {
    let (side, k) = tile_key(target);
    if side { page.side.remove(&k) } else { page.key.remove(&k) }
}

/// Кладёт плитку на место; пустую — убирает, чтобы в файле не копились пустые таблицы.
pub fn tile_set(page: &mut PageConfig, target: Target, tile: TileConfig) {
    if tile.is_empty() {
        tile_remove(page, target);
        return;
    }
    let (side, k) = tile_key(target);
    if side { page.side.insert(k, tile) } else { page.key.insert(k, tile) };
}

/// На экранчик нельзя то, что срабатывает по нажатию.
pub fn fits(tile: &TileConfig, target: Target) -> bool {
    matches!(target, Target::Key(_)) || (tile.command.is_none() && tile.page.is_none())
}

/// Растяжка, которая занимает место.
pub fn span_at(page: &PageConfig, target: Target) -> Option<usize> {
    page.span.iter().position(|s| s.targets().contains(&target))
}

/// Перетаскивание: на пустое место плитка переезжает, на занятое — меняется местами.
pub fn move_tile(page: &mut PageConfig, from: Target, to: Target) -> Result<(), String> {
    if from == to {
        return Ok(());
    }
    if span_at(page, to).is_some() || span_at(page, from).is_some() {
        return Err("там растяжка — её места меняются в её настройках".into());
    }
    let a = tile_get(page, from).cloned().unwrap_or_default();
    let b = tile_get(page, to).cloned().unwrap_or_default();
    if !fits(&a, to) || !fits(&b, from) {
        return Err("экранчик не нажимается — плитку с командой или переходом туда не поставить".into());
    }
    tile_set(page, to, a);
    tile_set(page, from, b);
    Ok(())
}

/// Вставка скопированной плитки. На экранчик — без команды и перехода.
pub fn paste_tile(page: &mut PageConfig, target: Target, mut tile: TileConfig) -> Result<(), String> {
    if span_at(page, target).is_some() {
        return Err("здесь растяжка — сначала удали или разбей её".into());
    }
    if matches!(target, Target::Side(_)) {
        tile.command = None;
        tile.page = None;
    }
    tile_set(page, target, tile);
    Ok(())
}

/// Массовая правка: что поменяли в `before` → `after`, то же меняем в `tile`.
/// Остальные поля `tile` не трогаем: у выбранных плиток могут быть разные тексты.
pub fn apply_diff(before: &TileConfig, after: &TileConfig, tile: &mut TileConfig) {
    let (Ok(b), Ok(a), Ok(mut t)) = (toml::Table::try_from(before), toml::Table::try_from(after), toml::Table::try_from(&*tile))
    else {
        return;
    };
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for k in keys {
        if a.get(k) != b.get(k) {
            match a.get(k) {
                Some(v) => t.insert(k.clone(), v.clone()),
                None => t.remove(k),
            };
        }
    }
    if let Ok(new) = t.try_into() {
        *tile = new;
    }
}

// ── Растяжки ─────────────────────────────────────────────────────────────────

fn set_frames(span: &mut SpanConfig, frames: Vec<String>) {
    span.text = match <[String; 1]>::try_from(frames) {
        Ok([one]) => OneOrMany::One(one),
        Err(many) => OneOrMany::Many(many),
    };
}

/// Объединить места в растяжку. Плитки на них уходят; если у всех одна и та же команда,
/// переход или цвета — они переходят растяжке. Однословные тексты становятся частями,
/// остальные места получают номера, чтобы было видно порядок.
pub fn merge_into_span(page: &mut PageConfig, targets: &[Target]) -> Result<usize, String> {
    let Some(first) = targets.first() else { return Err("не выбрано ни одного места".into()) };
    let side = matches!(first, Target::Side(_));
    if targets.iter().any(|t| matches!(t, Target::Side(_)) != side) {
        return Err("растяжка — либо на кнопках, либо на экранчике, не вперемешку".into());
    }
    if targets.iter().any(|&t| span_at(page, t).is_some()) {
        return Err("одно из мест уже в другой растяжке".into());
    }
    let tiles: Vec<TileConfig> = targets.iter().map(|&t| tile_get(page, t).cloned().unwrap_or_default()).collect();
    let common = |f: fn(&TileConfig) -> Option<String>| {
        let first = f(&tiles[0]);
        tiles.iter().all(|t| f(t) == first).then_some(first).flatten()
    };
    let parts: Vec<String> = tiles
        .iter()
        .enumerate()
        .map(|(i, t)| match t.text.as_deref().map(str::trim) {
            Some(w) if !w.is_empty() && !w.contains(char::is_whitespace) => w.to_string(),
            _ => (i + 1).to_string(),
        })
        .collect();
    let numbers: Vec<u8> = targets
        .iter()
        .map(|t| match *t {
            Target::Key(k) | Target::Side(k) => k,
        })
        .collect();
    let mut span = if side { SpanConfig::new_side(numbers) } else { SpanConfig::new_keys(numbers) };
    span.text = OneOrMany::One(parts.join(" "));
    span.background = tiles[0].background.filter(|c| tiles.iter().all(|t| t.background == Some(*c)));
    span.foreground = tiles[0].foreground.filter(|c| tiles.iter().all(|t| t.foreground == Some(*c)));
    if !side {
        span.command = common(|t| t.command.clone());
        span.page = common(|t| t.page.clone());
    }
    for &t in targets {
        tile_remove(page, t);
    }
    page.span.push(span);
    Ok(page.span.len() - 1)
}

/// Растяжку — обратно в отдельные плитки: каждая получает свою часть первого кадра
/// и общие настройки растяжки.
pub fn split_span(page: &mut PageConfig, index: usize) -> Vec<Target> {
    if index >= page.span.len() {
        return Vec::new();
    }
    let span = page.span.remove(index);
    let parts = span.parts().into_iter().next().unwrap_or_default();
    let targets = span.targets();
    for (i, &t) in targets.iter().enumerate() {
        let tile = TileConfig {
            text: parts.get(i).cloned(),
            background: span.background,
            foreground: span.foreground,
            command: span.command.clone(),
            page: span.page.clone(),
            ..Default::default()
        };
        tile_set(page, t, tile);
    }
    targets
}

/// Добавить место в растяжку или убрать его. Если части кадров совпадали с местами,
/// они сдвигаются вместе с местами: убранное место уносит свою часть, новое получает
/// свой номер — видно, куда встанет следующая часть. Последнее место не убирается:
/// растяжки без мест не бывает.
pub fn toggle_span_place(span: &mut SpanConfig, target: Target) {
    let n = span.targets().len();
    let mut frames = span.parts();
    let aligned = frames.iter().all(|p| p.len() == n);
    let (Target::Key(num) | Target::Side(num)) = target;
    let side = matches!(target, Target::Side(_));
    // Растяжка одного вида: место другого вида сюда не добавить.
    if n > 0 && side != !span.side.is_empty() {
        return;
    }
    let list = if side { &mut span.side } else { &mut span.keys };
    match list.iter().position(|&x| x == num) {
        Some(_) if n <= 1 => return,
        Some(i) => {
            list.remove(i);
            if aligned {
                frames.iter_mut().for_each(|f| {
                    f.remove(i);
                });
            }
        }
        None => {
            list.push(num);
            if aligned {
                frames.iter_mut().for_each(|f| f.push((n + 1).to_string()));
            }
        }
    }
    if aligned {
        set_frames(span, frames.into_iter().map(|f| f.join(" ")).collect());
    }
}

/// Кадры растяжки с задержкой каждого — так их удобно править построчно.
pub fn frames(span: &SpanConfig) -> Vec<(String, f64)> {
    let delays = span.frame_delays();
    span.text.to_vec().into_iter().enumerate().map(|(i, f)| (f, delays.get(i).copied().unwrap_or(0.5))).collect()
}

/// Записать кадры обратно. Одинаковые задержки сворачиваются в одно число,
/// у единственного кадра задержки нет вовсе — анимировать нечего.
pub fn set_span_frames(span: &mut SpanConfig, frames: Vec<(String, f64)>) {
    let delays: Vec<f64> = frames.iter().map(|(_, d)| *d).collect();
    span.delays = match delays.as_slice() {
        [] | [_] => None,
        [first, rest @ ..] if rest.iter().all(|d| d == first) => Some(OneOrMany::One(*first)),
        _ => Some(OneOrMany::Many(delays)),
    };
    set_frames(span, frames.into_iter().map(|(f, _)| f).collect());
}

// ── Страницы ─────────────────────────────────────────────────────────────────

pub fn rename_page(cfg: &mut Config, old: &str, new: &str) {
    let Some(page) = cfg.page.remove(old) else { return };
    cfg.page.insert(new.to_string(), page);
    let fix = |p: &mut Option<String>| {
        if p.as_deref() == Some(old) {
            *p = Some(new.to_string());
        }
    };
    if cfg.start_page == old {
        cfg.start_page = new.to_string();
    }
    if let Some(sleep) = &mut cfg.sleep
        && sleep.page == old
    {
        sleep.page = new.to_string();
    }
    for page in cfg.page.values_mut() {
        page.key.values_mut().chain(page.side.values_mut()).for_each(|t| fix(&mut t.page));
        page.span.iter_mut().for_each(|s| fix(&mut s.page));
    }
}

/// Удаляет страницу и всё, что на неё ссылалось. Возвращает страницу, которую показать вместо неё.
pub fn delete_page(cfg: &mut Config, name: &str) -> Option<String> {
    if cfg.page.len() <= 1 {
        return None;
    }
    cfg.page.remove(name);
    let first = cfg.page.keys().next().cloned().unwrap_or_default();
    if cfg.start_page == name {
        cfg.start_page = first.clone();
    }
    if cfg.sleep.as_ref().is_some_and(|s| s.page == name) {
        cfg.sleep = None;
    }
    let unlink = |p: &mut Option<String>| {
        if p.as_deref() == Some(name) {
            *p = None;
        }
    };
    for page in cfg.page.values_mut() {
        page.key.values_mut().for_each(|t| unlink(&mut t.page));
        page.span.iter_mut().for_each(|s| unlink(&mut s.page));
        // Кнопка, которая только и делала, что вела на удалённую страницу, теперь пустая.
        page.key.retain(|_, t| !t.is_empty());
    }
    Some(first)
}

/// Свободное имя вида `name-2`, `name-3`…
pub fn free_page_name(cfg: &Config, base: &str) -> String {
    (2..).map(|i| format!("{base}-{i}")).find(|n| !cfg.page.contains_key(n)).expect("бесконечный ряд")
}

pub fn duplicate_page(cfg: &mut Config, name: &str) -> Option<String> {
    let page = cfg.page.get(name)?.clone();
    let new = free_page_name(cfg, name);
    cfg.page.insert(new.clone(), page);
    Some(new)
}

pub fn page_name_error(name: &str, existing: &[String], renaming: Option<&str>) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return Some("введи имя".into());
    }
    if name.chars().any(|c| !(c.is_alphanumeric() || c == '-' || c == '_')) {
        return Some("только буквы, цифры, «-» и «_»".into());
    }
    if renaming != Some(name) && existing.iter().any(|e| e == name) {
        return Some("такая страница уже есть".into());
    }
    None
}

// ── История ──────────────────────────────────────────────────────────────────

/// Правки чаще этого склеиваются в один шаг: набранное слово отменяется целиком.
const COALESCE: Duration = Duration::from_millis(1000);
const DEPTH: usize = 200;

/// Отмена и повтор. Снимок конфига берётся, когда он поменялся, — редактору не нужно
/// помнить о истории в каждом поле.
pub struct History {
    undo: Vec<Config>,
    redo: Vec<Config>,
    last: Config,
    last_toml: String,
    last_change: Option<Instant>,
    split: bool,
}

impl History {
    pub fn new(cfg: &Config) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            last: cfg.clone(),
            last_toml: cfg.to_toml().unwrap_or_default(),
            last_change: None,
            split: false,
        }
    }

    /// Раз в кадр, после всех правок: запомнить, если конфиг поменялся.
    pub fn track(&mut self, cfg: &Config, toml: &str) {
        if toml == self.last_toml {
            return;
        }
        let coalesce = !self.split && self.last_change.is_some_and(|t| t.elapsed() < COALESCE);
        if !coalesce {
            self.undo.push(std::mem::replace(&mut self.last, cfg.clone()));
            if self.undo.len() > DEPTH {
                self.undo.remove(0);
            }
        } else {
            self.last = cfg.clone();
        }
        self.redo.clear();
        self.last_toml = toml.to_string();
        // Отдельное действие (очистить, объединить…) — отдельный шаг с обеих сторон.
        self.last_change = if self.split { None } else { Some(Instant::now()) };
        self.split = false;
    }

    /// Следующая правка — отдельный шаг, даже если сразу после набора текста.
    pub fn split(&mut self) {
        self.split = true;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, cfg: &mut Config) -> bool {
        let Some(prev) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(cfg, prev));
        self.reset(cfg);
        true
    }

    pub fn redo(&mut self, cfg: &mut Config) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(cfg, next));
        self.reset(cfg);
        true
    }

    fn reset(&mut self, cfg: &Config) {
        self.last = cfg.clone();
        self.last_toml = cfg.to_toml().unwrap_or_default();
        self.last_change = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(toml_text: &str) -> PageConfig {
        toml::from_str(toml_text).unwrap()
    }

    fn text(tile: Option<&TileConfig>) -> Option<&str> {
        tile.and_then(|t| t.text.as_deref())
    }

    #[test]
    fn move_and_swap() {
        let mut p = page("[key.0]\ntext = \"a\"\n[key.1]\ntext = \"b\"\ncommand = \"x\"");
        move_tile(&mut p, Target::Key(0), Target::Key(5)).unwrap();
        assert_eq!(text(tile_get(&p, Target::Key(5))), Some("a"));
        assert!(tile_get(&p, Target::Key(0)).is_none());
        move_tile(&mut p, Target::Key(5), Target::Key(1)).unwrap();
        assert_eq!(text(tile_get(&p, Target::Key(1))), Some("a"));
        assert_eq!(text(tile_get(&p, Target::Key(5))), Some("b"));
        // С командой на экранчик нельзя — и ничего не меняется.
        assert!(move_tile(&mut p, Target::Key(5), Target::Side(0)).is_err());
        assert_eq!(text(tile_get(&p, Target::Key(5))), Some("b"));
        move_tile(&mut p, Target::Key(1), Target::Side(0)).unwrap();
        assert_eq!(text(tile_get(&p, Target::Side(0))), Some("a"));
    }

    #[test]
    fn merge_keeps_common_action_and_split_restores() {
        let mut p = page("[key.5]\npage = \"main\"\ntext = \"≽\"\n[key.6]\npage = \"main\"\n[key.7]\npage = \"main\"\ntext = \"два слова\"");
        let i = merge_into_span(&mut p, &[Target::Key(5), Target::Key(6), Target::Key(7)]).unwrap();
        let span = &p.span[i];
        assert_eq!(span.keys, vec![5, 6, 7]);
        assert_eq!(span.text.to_vec(), vec!["≽ 2 3".to_string()]);
        assert_eq!(span.page.as_deref(), Some("main"));
        assert!(p.key.is_empty());

        let back = split_span(&mut p, i);
        assert_eq!(back.len(), 3);
        assert!(p.span.is_empty());
        assert_eq!(text(tile_get(&p, Target::Key(6))), Some("2"));
        assert_eq!(tile_get(&p, Target::Key(7)).unwrap().page.as_deref(), Some("main"));

        assert!(merge_into_span(&mut p, &[Target::Key(1), Target::Side(0)]).is_err());
    }

    #[test]
    fn toggling_places_moves_parts() {
        let mut s = SpanConfig::new_keys(vec![5, 6, 7]);
        s.text = OneOrMany::Many(vec!["a b c".into(), "x y z".into()]);
        toggle_span_place(&mut s, Target::Key(6));
        assert_eq!(s.keys, vec![5, 7]);
        assert_eq!(s.text.to_vec(), vec!["a c".to_string(), "x z".to_string()]);
        toggle_span_place(&mut s, Target::Key(9));
        assert_eq!(s.keys, vec![5, 7, 9]);
        assert_eq!(s.text.to_vec(), vec!["a c 3".to_string(), "x z 3".to_string()]);
        // Другой вид места не добавляется, последнее место не убирается.
        toggle_span_place(&mut s, Target::Side(0));
        assert_eq!(s.targets().len(), 3);
        let mut one = SpanConfig::new_side(vec![1]);
        toggle_span_place(&mut one, Target::Side(1));
        assert_eq!(one.side, vec![1]);
        toggle_span_place(&mut one, Target::Side(2));
        assert_eq!(one.side, vec![1, 2]);
    }

    #[test]
    fn frames_round_trip() {
        let mut s = SpanConfig::new_keys(vec![1]);
        set_span_frames(&mut s, vec![("a".into(), 0.3), ("b".into(), 0.3)]);
        assert!(matches!(s.delays, Some(OneOrMany::One(d)) if d == 0.3));
        set_span_frames(&mut s, vec![("a".into(), 4.0), ("b".into(), 0.15)]);
        assert_eq!(frames(&s), vec![("a".to_string(), 4.0), ("b".to_string(), 0.15)]);
        set_span_frames(&mut s, vec![("a".into(), 4.0)]);
        assert!(s.delays.is_none());
        assert!(matches!(s.text, OneOrMany::One(_)));
    }

    #[test]
    fn bulk_edit_changes_only_touched_fields() {
        let before = TileConfig { text: Some("first".into()), ..Default::default() };
        let after = TileConfig { text: Some("first".into()), page: Some("main".into()), ..Default::default() };
        let mut other = TileConfig { text: Some("second".into()), command: Some("x".into()), ..Default::default() };
        apply_diff(&before, &after, &mut other);
        assert_eq!(other.text.as_deref(), Some("second"));
        assert_eq!(other.page.as_deref(), Some("main"));
        assert_eq!(other.command.as_deref(), Some("x"));
        // Убранное поле убирается и у остальных.
        apply_diff(&after, &before, &mut other);
        assert!(other.page.is_none());
    }

    #[test]
    fn history_coalesces_and_splits() {
        let mut cfg: Config = toml::from_str("").unwrap();
        let mut h = History::new(&cfg);
        let edit = |cfg: &mut Config, h: &mut History, b: u8| {
            cfg.brightness = b;
            h.track(cfg, &cfg.to_toml().unwrap());
        };
        edit(&mut cfg, &mut h, 10);
        edit(&mut cfg, &mut h, 20); // склеилось с предыдущим
        h.split();
        edit(&mut cfg, &mut h, 30);
        assert!(h.undo(&mut cfg));
        assert_eq!(cfg.brightness, 20);
        assert!(h.undo(&mut cfg));
        assert_eq!(cfg.brightness, 80);
        assert!(!h.undo(&mut cfg));
        assert!(h.redo(&mut cfg));
        assert_eq!(cfg.brightness, 20);
    }

    #[test]
    fn delete_page_unlinks() {
        let mut cfg: Config = toml::from_str("[page.main.key.0]\npage = \"x\"\n[page.main.key.1]\npage = \"x\"\ntext = \"t\"\n[page.x.key.0]\ntext = \"b\"").unwrap();
        assert_eq!(delete_page(&mut cfg, "x").as_deref(), Some("main"));
        let main = &cfg.page["main"];
        assert!(!main.key.contains_key("0"));
        assert!(main.key["1"].page.is_none());
        assert_eq!(free_page_name(&cfg, "main"), "main-2");
    }
}
