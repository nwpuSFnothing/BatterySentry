use std::time::{Duration, Instant};

pub(super) const CLOSE_GRACE: Duration = Duration::from_secs(2);
pub(super) const KILL_GRACE: Duration = Duration::from_secs(2);
const READY_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Intent {
    Show,
    Toggle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Starting,
    Running,
    Awaiting(Intent),
    Unresponsive,
    Closing,
}

#[derive(Debug)]
pub(super) struct State {
    pub(super) phase: Phase,
    pub(super) deadline: Option<Instant>,
    pub(super) reopen: bool,
    pub(super) startup_failed: bool,
    pub(super) prompt_active: bool,
}

impl State {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            phase: Phase::Starting,
            deadline: Some(now + READY_TIMEOUT),
            reopen: false,
            startup_failed: false,
            prompt_active: false,
        }
    }

    // There is only one window command in flight on this session's private pipes.
    pub(super) fn request(&mut self, intent: Intent, now: Instant) -> Option<Intent> {
        match self.phase {
            Phase::Running => {
                self.phase = Phase::Awaiting(intent);
                self.deadline = Some(now + RESPONSE_TIMEOUT);
                self.reopen = intent == Intent::Show;
                Some(intent)
            }
            Phase::Closing => {
                self.reopen = true;
                None
            }
            Phase::Awaiting(Intent::Toggle) if intent == Intent::Show => {
                self.reopen = true;
                None
            }
            _ => None,
        }
    }

    pub(super) fn acknowledged(&mut self) {
        self.phase = Phase::Running;
        self.deadline = None;
        self.reopen = false;
        self.prompt_active = false;
    }

    // Returns true on the first transition, when the writer needs a close signal.
    pub(super) fn close(&mut self, now: Instant) -> bool {
        if self.phase == Phase::Closing {
            return false;
        }
        self.startup_failed = self.phase == Phase::Starting;
        self.phase = Phase::Closing;
        self.deadline = Some(now + CLOSE_GRACE);
        self.prompt_active = false;
        true
    }

    pub(super) fn response_timed_out(&mut self, now: Instant) -> bool {
        if matches!(self.phase, Phase::Awaiting(_)) && self.is_due(now) {
            self.phase = Phase::Unresponsive;
            self.deadline = None;
            return true;
        }
        false
    }

    pub(super) fn is_due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    // Only a still-current prompt can authorize a restart. 'Wait' abandons the
    // open intent but leaves the outstanding command eligible for a late ack.
    pub(super) fn resolve_prompt(&mut self, restart: bool) -> bool {
        if self.phase != Phase::Unresponsive || !std::mem::take(&mut self.prompt_active) {
            return false;
        }
        self.reopen = restart;
        restart
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn awaiting(intent: Intent, now: Instant) -> State {
        let mut state = State::new(now);
        state.acknowledged();
        assert_eq!(state.request(intent, now), Some(intent));
        state
    }

    #[test]
    fn timeouts_require_confirmation_and_wait_accepts_late_ack() {
        let now = Instant::now();
        let mut state = awaiting(Intent::Show, now);
        assert!(!state.response_timed_out(now));
        assert!(state.response_timed_out(now + RESPONSE_TIMEOUT));
        assert_eq!(state.phase, Phase::Unresponsive);
        assert_eq!(state.deadline, None);
        assert_eq!(state.request(Intent::Toggle, now), None);
        assert!(!state.resolve_prompt(true), "no current prompt");
        state.prompt_active = true;
        assert!(!state.resolve_prompt(false));
        assert!(!state.reopen);
        state.acknowledged();
        assert_eq!(state.request(Intent::Show, now), Some(Intent::Show));
    }

    #[test]
    fn stale_confirmation_cannot_restart_after_recovery_or_disconnect() {
        let now = Instant::now();
        let mut state = awaiting(Intent::Toggle, now);
        state.response_timed_out(now + RESPONSE_TIMEOUT);
        state.prompt_active = true;
        state.acknowledged();
        state.request(Intent::Toggle, now);
        state.response_timed_out(now + RESPONSE_TIMEOUT);
        assert!(!state.resolve_prompt(true), "old prompt, new timeout");
        state.prompt_active = true;
        state.close(now);
        assert!(!state.resolve_prompt(true), "pipe already disconnected");
        assert!(!state.reopen, "do not replay a timed-out toggle");
    }

    #[test]
    fn confirmed_restart_and_fast_reopen_keep_one_open_intent() {
        let now = Instant::now();
        let mut state = awaiting(Intent::Toggle, now);
        state.response_timed_out(now + RESPONSE_TIMEOUT);
        state.prompt_active = true;
        assert!(state.resolve_prompt(true));
        assert!(state.close(now));
        assert_eq!(state.request(Intent::Show, now), None);
        assert_eq!(state.request(Intent::Toggle, now), None);
        assert!(!state.close(now + Duration::from_secs(1)));
        assert!(state.reopen);
        assert_eq!(state.deadline, Some(now + CLOSE_GRACE));
    }

    #[test]
    fn only_explicit_open_is_replayed_after_close() {
        let now = Instant::now();
        let mut toggle = awaiting(Intent::Toggle, now);
        assert_eq!(toggle.request(Intent::Toggle, now), None);
        toggle.close(now);
        assert!(!toggle.reopen);

        let mut toggle = awaiting(Intent::Toggle, now);
        assert_eq!(toggle.request(Intent::Show, now), None);
        toggle.close(now);
        assert!(toggle.reopen);

        let mut show = awaiting(Intent::Show, now);
        show.close(now);
        assert!(show.reopen);

        let mut startup = State::new(now);
        assert_eq!(startup.request(Intent::Show, now), None);
        startup.close(now);
        assert!(startup.startup_failed);
        assert!(!startup.reopen, "startup failures must not loop");
    }
}
