//! Слежение за системой: сон ПК (logind по D-Bus) и бездействие пользователя
//! (Wayland, протокол ext-idle-notify-v1). Каждое — в своём потоке, события уходят
//! в основной цикл демона. Если что-то недоступно, демон работает без этого.

use std::{
    sync::mpsc::{self, Sender},
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat},
};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};

use crate::daemon::Event;

/// Сколько ждать, пока панель нарисует экран сна, прежде чем отпустить систему.
const SUSPEND_DRAW_TIMEOUT: Duration = Duration::from_secs(3);

// ------------------------------------------------------------ сон ПК

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> zbus::Result<zbus::zvariant::OwnedFd>;

    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

/// Следит за сном ПК. Держит «отсрочку» logind: перед сном система ждёт,
/// пока демон нарисует экран сна (и подтвердит через `Event::Suspend::done`).
pub fn suspend(tx: Sender<Event>) {
    thread::spawn(move || {
        if let Err(e) = suspend_loop(&tx) {
            eprintln!("Сон ПК не отслеживается: {e:#}");
        }
    });
}

fn suspend_loop(tx: &Sender<Event>) -> Result<()> {
    let conn = zbus::blocking::Connection::system().context("нет системной шины D-Bus")?;
    let manager = ManagerProxyBlocking::new(&conn)?;
    // Подписка — до блокировки, чтобы не пропустить сигнал между ними.
    let signals = manager.receive_prepare_for_sleep()?;
    let inhibit = || manager.inhibit("sleep", "VoidPanel", "Показать на панели экран сна", "delay");
    let mut lock = Some(inhibit().context("logind не дал отсрочку сна")?);

    for signal in signals {
        if signal.args()?.start {
            let (done, drawn) = mpsc::channel();
            tx.send(Event::Suspend { done })?;
            drawn.recv_timeout(SUSPEND_DRAW_TIMEOUT).ok();
            // Отпускаем — теперь система засыпает.
            drop(lock.take());
        } else {
            tx.send(Event::Resume)?;
            lock = Some(inhibit()?);
        }
    }
    Ok(())
}

// ------------------------------------------------------------ бездействие

/// Следит за бездействием через композитор: `idle: true`, когда пользователь не трогал
/// мышь и клавиатуру `timeout`, `false` — когда вернулся. Первым приходит
/// `idle: false` — «слежение работает».
///
/// Запреты на бездействие (видеоплеер, звонок в Discord) по умолчанию не учитываются:
/// они нужны, чтобы не гас монитор, а панели незачем бодрствовать, пока ПК никто не трогает.
pub fn idle(timeout: Duration, respect_inhibitors: bool, generation: u64, tx: Sender<Event>) {
    thread::spawn(move || {
        if let Err(e) = idle_loop(timeout, respect_inhibitors, generation, tx) {
            eprintln!("Бездействие ПК не отслеживается ({e:#}) — засыпаю только по бездействию панели");
        }
    });
}

struct IdleState {
    tx: Sender<Event>,
    generation: u64,
}

fn idle_loop(timeout: Duration, respect_inhibitors: bool, generation: u64, tx: Sender<Event>) -> Result<()> {
    let conn = Connection::connect_to_env().context("нет Wayland")?;
    let (globals, mut queue) = registry_queue_init::<IdleState>(&conn)?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).context("нет wl_seat")?;
    let notifier: ExtIdleNotifierV1 =
        globals.bind(&qh, 1..=2, ()).context("композитор не поддерживает ext-idle-notify-v1")?;
    let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    // «Только ввод» появился во второй версии протокола; в первой запреты учитываются всегда.
    let _notification = if !respect_inhibitors && notifier.version() >= 2 {
        notifier.get_input_idle_notification(ms, &seat, &qh, ())
    } else {
        if !respect_inhibitors {
            eprintln!("Композитор знает только ext-idle-notify v1 — запреты на бездействие будут учитываться");
        }
        notifier.get_idle_notification(ms, &seat, &qh, ())
    };

    tx.send(Event::PcIdle { generation, idle: false })?;
    let mut state = IdleState { tx, generation };
    loop {
        queue.blocking_dispatch(&mut state).context("связь с композитором потеряна")?;
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for IdleState {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idle = matches!(event, ext_idle_notification_v1::Event::Idled);
        state.tx.send(Event::PcIdle { generation: state.generation, idle }).ok();
    }
}

/// У остальных объектов события нам не нужны.
macro_rules! ignore_events {
    ($($proxy:ty, $data:ty);*) => {$(
        impl Dispatch<$proxy, $data> for IdleState {
            fn event(_: &mut Self, _: &$proxy, _: <$proxy as Proxy>::Event, _: &$data, _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(wl_registry::WlRegistry, GlobalListContents; wl_seat::WlSeat, (); ExtIdleNotifierV1, ());
