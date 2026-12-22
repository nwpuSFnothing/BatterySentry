//! A device change marks discovery dirty immediately. Only a refresh trigger
//! (normally the debounce timer) requests a follow-up scan while busy.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum RefreshState {
    #[default]
    Idle,
    Dirty,
    Running,
    RunningDirty,
    RescanQueued,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Request {
    Refresh,
    Rescan,
}

impl RefreshState {
    pub(super) fn busy(self) -> bool {
        matches!(
            self,
            Self::Running | Self::RunningDirty | Self::RescanQueued
        )
    }

    pub(super) fn invalidate(&mut self) {
        *self = match self {
            Self::Idle | Self::Dirty => Self::Dirty,
            Self::Running | Self::RunningDirty => Self::RunningDirty,
            Self::RescanQueued => Self::RescanQueued,
        };
    }

    pub(super) fn request(&mut self, send: impl FnOnce(Request) -> bool) -> bool {
        let request = match self {
            Self::Idle => Request::Refresh,
            Self::Dirty => Request::Rescan,
            Self::RunningDirty => {
                *self = Self::RescanQueued;
                return false;
            }
            Self::Running | Self::RescanQueued => return false,
        };
        if !send(request) {
            return false;
        }
        *self = Self::Running;
        true
    }

    /// Success and failure both release the worker. Only a queued request runs immediately.
    pub(super) fn finish(&mut self) -> bool {
        let queued = *self == Self::RescanQueued;
        *self = match self {
            Self::Running | Self::Idle => Self::Idle,
            Self::RunningDirty | Self::Dirty | Self::RescanQueued => Self::Dirty,
        };
        queued
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_requests_are_ignored_and_hotplug_waits_for_timer() {
        let mut state = RefreshState::default();
        assert!(state.request(|r| r == Request::Refresh));
        assert!(!state.request(|_| panic!("duplicate refresh")));
        state.invalidate();
        assert!(!state.finish());
        assert!(!state.busy());
        assert!(state.request(|r| r == Request::Rescan));
    }

    #[test]
    fn repeated_rescans_survive_failed_scan_and_coalesce() {
        let mut state = RefreshState::Running;
        for _ in 0..3 {
            state.invalidate();
            assert!(!state.request(|_| panic!("worker is busy")));
        }
        assert!(state.finish());
        assert!(state.request(|r| r == Request::Rescan));
        assert!(!state.finish());
        assert_eq!(state, RefreshState::Idle);
    }

    #[test]
    fn failed_send_preserves_request_for_retry() {
        for (mut state, expected) in [
            (RefreshState::Idle, Request::Refresh),
            (RefreshState::Dirty, Request::Rescan),
        ] {
            assert!(!state.request(|_| false));
            assert!(!state.busy());
            assert!(state.request(|r| r == expected));
            assert!(state.busy());
        }
    }
}
