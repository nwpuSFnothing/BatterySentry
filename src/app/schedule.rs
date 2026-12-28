//! One Tokio deadline for periodic refresh, device-change debounce and cache expiry.
//! Only the host consumes deadlines, so delayed Windows messages cannot trigger
//! superseded scans. The runtime never waits for the host to handle a message.
use super::{Duration, HWND, Instant, PostMessageW, WM_DUE};
use tokio::{sync::watch, time};

#[derive(Clone, Copy)]
struct Deadlines {
    periodic: Instant,
    debounce: Option<Instant>,
    expiry: Option<Instant>,
}

impl Deadlines {
    fn next(self) -> Instant {
        self.debounce
            .into_iter()
            .chain(self.expiry)
            .fold(self.periodic, Instant::min)
    }
}

pub(super) struct Schedule(watch::Sender<Deadlines>);

impl Schedule {
    pub(super) fn new(
        host: usize,
        seconds: u32,
    ) -> (Self, impl Future<Output = ()> + Send + 'static) {
        let (tx, mut rx) = watch::channel(Deadlines {
            periodic: Instant::now() + Duration::from_secs(seconds.into()),
            debounce: None,
            expiry: None,
        });
        let task = async move {
            loop {
                let next = rx.borrow_and_update().next();
                match time::timeout_at(next.into(), rx.changed()).await {
                    Ok(Ok(())) => continue,
                    Ok(Err(_)) => return,
                    Err(_) => {}
                }
                // SAFETY: pointer-free wakeup. The host rechecks the current deadlines.
                if unsafe { PostMessageW(host as HWND, WM_DUE, 0, 0) } == 0 {
                    // A saturated Windows queue must not lose the only timer wake.
                    time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
                // A nested Win32 message pump can consume a wake while App is
                // borrowed. Retry only an overdue, unacknowledged notification.
                if matches!(
                    time::timeout(Duration::from_secs(2), rx.changed()).await,
                    Ok(Err(_))
                ) {
                    return;
                }
            }
        };
        (Self(tx), task)
    }

    pub(super) fn set_interval(&self, seconds: u32) {
        self.0
            .send_modify(|d| d.periodic = Instant::now() + Duration::from_secs(seconds.into()));
    }

    pub(super) fn debounce(&self, at: Option<Instant>) {
        self.0.send_if_modified(|d| {
            let changed = d.debounce != at;
            d.debounce = at;
            changed
        });
    }

    pub(super) fn expiry(&self, at: Option<Instant>) {
        self.0.send_if_modified(|d| {
            let changed = d.expiry != at;
            d.expiry = at;
            changed
        });
    }

    pub(super) fn take_due(&self, seconds: u32) -> (bool, bool) {
        let now = Instant::now();
        let mut refresh = false;
        let mut expire = false;
        self.0.send_modify(|d| {
            if d.periodic <= now {
                // Never replay intervals missed during sleep.
                d.periodic = now + Duration::from_secs(seconds.into());
                refresh = true;
            }
            if d.debounce.is_some_and(|at| at <= now) {
                d.debounce = None;
                refresh = true;
            }
            if d.expiry.is_some_and(|at| at <= now) {
                d.expiry = None;
                expire = true;
            }
        });
        (refresh, expire)
    }
}
