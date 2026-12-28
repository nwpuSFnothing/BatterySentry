use battery_ipc::{
    Client, OPERATION_TIMEOUT, Operation, OperationReply, Outcome, Rejected, RequestId,
};
use std::{num::NonZeroU64, time::Instant};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    Idle,
    Pending {
        id: RequestId,
        deadline: Instant,
        accepted: bool,
    },
    Rejected(Rejected),
    Completed(Outcome),
    Unknown,
}

impl Status {
    pub(super) fn pending(self) -> bool {
        matches!(self, Self::Pending { .. })
    }

    fn deadline(self) -> Option<Instant> {
        if let Self::Pending { deadline, .. } = self {
            Some(deadline)
        } else {
            None
        }
    }

    fn expire(&mut self, now: Instant) -> bool {
        if self.deadline().is_some_and(|end| now >= end) {
            *self = Self::Unknown;
            true
        } else {
            false
        }
    }
}

#[derive(Default)]
pub(super) struct Requests {
    last: u64,
    refresh: Status,
    reload: Status,
}

impl Requests {
    pub(super) fn status(&self, operation: Operation) -> Status {
        match operation {
            Operation::Refresh => self.refresh,
            Operation::ReloadPacks => self.reload,
        }
    }

    pub(super) fn start(&mut self, operation: Operation, now: Instant) -> Client {
        debug_assert!(
            !self.status(operation).pending(),
            "one outstanding request per operation"
        );
        let next = self
            .last
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .expect("panel request sequence exhausted u64");
        self.last = next.get();
        let id = RequestId(next);
        let status = Status::Pending {
            id,
            deadline: now + OPERATION_TIMEOUT,
            accepted: false,
        };
        match operation {
            Operation::Refresh => self.refresh = status,
            Operation::ReloadPacks => self.reload = status,
        }
        Client::Run { id, operation }
    }

    pub(super) fn reply(&mut self, id: RequestId, reply: OperationReply, now: Instant) {
        self.expire(now);
        for slot in [&mut self.refresh, &mut self.reload] {
            if let Status::Pending {
                id: pending,
                deadline,
                accepted,
            } = *slot
                && id == pending
            {
                *slot = match reply {
                    OperationReply::Accepted => Status::Pending {
                        id,
                        deadline,
                        accepted: true,
                    },
                    OperationReply::Rejected(reason) if !accepted => Status::Rejected(reason),
                    OperationReply::Completed(outcome) if accepted => Status::Completed(outcome),
                    _ => *slot,
                };
                break;
            }
        }
    }

    pub(super) fn expire(&mut self, now: Instant) -> bool {
        self.refresh.expire(now) | self.reload.expire(now)
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.refresh
            .deadline()
            .into_iter()
            .chain(self.reload.deadline())
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_reply_can_finish_an_accepted_request() {
        let now = Instant::now();
        let mut requests = Requests::default();
        let Client::Run { id, .. } = requests.start(Operation::Refresh, now) else {
            unreachable!()
        };
        let Client::Run { id: other, .. } = requests.start(Operation::ReloadPacks, now) else {
            unreachable!()
        };
        assert!(other > id);
        requests.reply(id, OperationReply::Accepted, now);
        requests.reply(other, OperationReply::Rejected(Rejected::Busy), now);
        assert!(requests.status(Operation::Refresh).pending());
        requests.reply(id, OperationReply::Completed(Outcome::Superseded), now);
        assert_eq!(
            requests.status(Operation::Refresh),
            Status::Completed(Outcome::Superseded)
        );
        assert_eq!(
            requests.status(Operation::ReloadPacks),
            Status::Rejected(Rejected::Busy)
        );
    }

    #[test]
    fn an_expired_reply_cannot_finish_a_retried_request() {
        let now = Instant::now();
        let mut requests = Requests::default();
        let Client::Run { id, .. } = requests.start(Operation::Refresh, now) else {
            unreachable!()
        };
        requests.reply(id, OperationReply::Accepted, now);
        let end = requests.deadline().expect("live request has a deadline");
        assert!(requests.expire(end));
        assert_eq!(requests.status(Operation::Refresh), Status::Unknown);
        requests.start(Operation::Refresh, end);
        requests.reply(id, OperationReply::Completed(Outcome::Succeeded), end);
        assert!(requests.status(Operation::Refresh).pending());
    }
}
