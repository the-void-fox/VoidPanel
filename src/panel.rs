//! Тонкий слой над hidapi для Mad Dog GK150K (внутри — Mirabox HSV293S, протокол v1).
//!
//! Все команды — это HID output report: `0x00` (report id) + 512 байт полезной нагрузки.
//! Команда начинается с префикса `CRT\0\0`, дальше трёхбуквенный код и аргументы.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use hidapi::{HidApi, HidDevice, HidError};

pub const VID: u16 = 0x0c00;
pub const PID: u16 = 0x1000;
const USAGE_PAGE: u16 = 0xffa0;

pub const ROWS: u8 = 3;
pub const COLS: u8 = 5;
pub const KEY_COUNT: u8 = ROWS * COLS;
/// Экранчик справа от кнопок: три плитки сверху вниз, номера 16..18 в протоколе.
/// Только вывод — нажатий экранчик не присылает.
pub const SIDE_TILES: u8 = 3;
/// Всего мест под картинки: 15 кнопок + 3 плитки экранчика.
pub const SLOTS: usize = (KEY_COUNT + SIDE_TILES) as usize;
/// Размер картинки кнопки: окно 85×85 видно целиком, 88 уже обрезается.
pub const KEY_IMAGE_SIZE: u32 = 85;
/// Размер плитки экранчика. Прошивка V2 режет всё по окну 80×80
/// (куски 80×152, которыми закрывают промежутки на 293S V3, здесь тоже обрезаются).
pub const SIDE_IMAGE_SIZE: u32 = 80;

const PACKET_SIZE: usize = 512;
const PREFIX: &[u8] = b"CRT\0\0";

/// Логический номер кнопки (0..15, по строкам слева направо, сверху вниз)
/// → номер кнопки в протоколе (0-based).
///
/// Устройство нумерует кнопки по столбцам: начиная с правого, сверху вниз.
pub fn logical_to_device(key: u8) -> u8 {
    let (row, col) = (key / COLS, key % COLS);
    (COLS - 1 - col) * ROWS + row
}

/// Номер кнопки в протоколе (0-based) → логический номер.
pub fn device_to_logical(dev: u8) -> u8 {
    let (col, row) = (COLS - 1 - dev / ROWS, dev % ROWS);
    row * COLS + col
}

/// Куда рисовать картинку.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// Кнопка, логический номер 0..15.
    Key(u8),
    /// Плитка экранчика справа, 0..3 сверху вниз.
    Side(u8),
}

impl Target {
    /// Сквозной номер места 0..SLOTS: сначала кнопки, потом плитки экранчика.
    pub fn from_slot(slot: usize) -> Self {
        match u8::try_from(slot) {
            Ok(k) if k < KEY_COUNT => Target::Key(k),
            _ => Target::Side((slot - KEY_COUNT as usize) as u8),
        }
    }

    pub fn slot(self) -> usize {
        match self {
            Target::Key(k) => usize::from(k),
            Target::Side(t) => usize::from(KEY_COUNT + t),
        }
    }

    /// Сторона квадратной картинки для этого места.
    pub fn image_size(self) -> u32 {
        match self {
            Target::Key(_) => KEY_IMAGE_SIZE,
            Target::Side(_) => SIDE_IMAGE_SIZE,
        }
    }

    /// Номер в протоколе (0-based).
    fn device_id(self) -> u8 {
        match self {
            Target::Key(k) => logical_to_device(k),
            Target::Side(t) => KEY_COUNT + t.min(SIDE_TILES - 1),
        }
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Target::Key(k) => write!(f, "кнопка {k}"),
            Target::Side(t) => write!(f, "плитка экранчика {t}"),
        }
    }
}

/// Событие от панели. Прошивка шлёт только нажатие, без отпускания.
#[derive(Debug, Clone, Copy)]
pub enum Input {
    /// Кнопка, логический номер 0..15.
    Key(u8),
    /// Любой другой код (как прислало устройство, 1-based) — для разведки.
    Unknown(u8),
}

pub struct Panel {
    dev: HidDevice,
    buf: Vec<u8>,
}

impl Panel {
    /// Находит и открывает первую подключённую панель.
    pub fn open() -> Result<Self> {
        let api = HidApi::new().context("не удалось инициализировать hidapi")?;

        let mut candidates: Vec<_> = api
            .device_list()
            .filter(|d| d.vendor_id() == VID && d.product_id() == PID)
            .collect();
        if candidates.is_empty() {
            bail!("панель не найдена (VID {VID:04x}, PID {PID:04x})");
        }
        // Если интерфейсов несколько — берём тот, что с vendor usage page.
        candidates.sort_by_key(|d| d.usage_page() != USAGE_PAGE);
        let info = candidates[0];

        let dev = info.open_device(&api).with_context(|| {
            format!(
                "не удалось открыть {:?} — проверь права доступа (udev-правило)",
                info.path()
            )
        })?;

        Ok(Self { dev, buf: Vec::with_capacity(PACKET_SIZE + 1) })
    }

    /// Версия прошивки (feature report 0x01).
    pub fn firmware_version(&self) -> Result<String> {
        let mut buf = [0u8; 20];
        buf[0] = 0x01;
        let n = self.dev.get_feature_report(&mut buf)?;
        let s = String::from_utf8_lossy(&buf[..n]);
        Ok(s.trim_matches(|c: char| c == '\0' || c.is_control()).to_string())
    }

    /// Будит экран. Вызывать один раз после открытия.
    pub fn init(&mut self) -> Result<()> {
        self.command(b"DIS", &[])
    }

    /// Яркость подсветки, 0..=100.
    pub fn set_brightness(&mut self, percent: u8) -> Result<()> {
        self.command(b"LIG", &[0, 0, percent.min(100)])
    }

    /// Очищает все кнопки.
    pub fn clear_all(&mut self) -> Result<()> {
        self.command(b"CLE", &[0, 0, 0, 0xff])
    }

    /// Загружает уже закодированный JPEG (см. `media::encode`).
    /// Изменение появится на экране только после [`Panel::flush`].
    /// Стоит ~28 мс на картинку плюс <1 мс на каждые 512 байт — размер почти не важен.
    pub fn write_image(&mut self, target: Target, jpeg: &[u8]) -> Result<()> {
        let len = u16::try_from(jpeg.len()).context("картинка больше 64 КиБ")?;
        let [hi, lo] = len.to_be_bytes();
        self.command(b"BAT", &[0, 0, hi, lo, target.device_id() + 1])?;

        for chunk in jpeg.chunks(PACKET_SIZE) {
            self.buf.clear();
            self.buf.push(0x00);
            self.buf.extend_from_slice(chunk);
            self.send_buf()?;
        }
        Ok(())
    }

    /// Применяет все загруженные картинки.
    pub fn flush(&mut self) -> Result<()> {
        self.command(b"STP", &[])
    }

    /// Держит соединение живым. Слать раз в несколько секунд.
    pub fn keep_alive(&mut self) -> Result<()> {
        self.command(b"CONNECT", &[])
    }

    /// Гасит экран и возвращает панель в режим «нет хоста».
    pub fn shutdown(&mut self) -> Result<()> {
        self.command(b"CLE", &[0, 0, b'D', b'C'])?;
        self.command(b"HAN", &[])
    }

    /// Ждёт событие не дольше `timeout`. `Ok(None)` — таймаут или служебный пакет.
    pub fn read_input(&mut self, timeout: Duration) -> Result<Option<Input>> {
        let mut data = [0u8; PACKET_SIZE];
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        let n = match self.dev.read_timeout(&mut data, ms) {
            Ok(n) => n,
            // Сигнал (Ctrl+C, SIGTERM от systemd) прервал ожидание — это не обрыв связи.
            Err(HidError::IoError { error }) if error.kind() == std::io::ErrorKind::Interrupted => {
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        };
        if n < 10 || !data.starts_with(b"ACK") {
            return Ok(None);
        }
        Ok(match data[9] {
            0 => None,
            raw @ 1..=KEY_COUNT => Some(Input::Key(device_to_logical(raw - 1))),
            raw => Some(Input::Unknown(raw)),
        })
    }

    fn command(&mut self, code: &[u8], args: &[u8]) -> Result<()> {
        self.buf.clear();
        self.buf.push(0x00);
        self.buf.extend_from_slice(PREFIX);
        self.buf.extend_from_slice(code);
        self.buf.extend_from_slice(args);
        self.send_buf()
    }

    fn send_buf(&mut self) -> Result<()> {
        self.buf.resize(PACKET_SIZE + 1, 0);
        self.dev.write(&self.buf).context("ошибка записи в панель")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Таблица, снятая с реального устройства: сырой номер (0-based) → логический.
    const DEVICE_TO_LOGICAL: [u8; 15] = [4, 9, 14, 3, 8, 13, 2, 7, 12, 1, 6, 11, 0, 5, 10];

    #[test]
    fn mapping_matches_hardware_table() {
        for (dev, &logical) in DEVICE_TO_LOGICAL.iter().enumerate() {
            assert_eq!(device_to_logical(dev as u8), logical);
            assert_eq!(logical_to_device(logical), dev as u8);
        }
    }
}
