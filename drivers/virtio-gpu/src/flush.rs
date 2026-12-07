// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The flush state machine (slice 6.10, G8; Review Focus 7), pure.
//!
//! A flush is a **pair** of chains on the control queue —
//! `TRANSFER_TO_HOST_2D` then `RESOURCE_FLUSH`, both over the whole surface —
//! posted together with one queue notification. TTY's `NOTIFY` asks for one.
//! At most one pair is in flight and at most one is owed:
//!
//! - idle, asked → post a pair (in flight, nothing owed);
//! - in flight, asked → owe one (`dirty`), post nothing;
//! - one chain of the pair back → still in flight, one fewer outstanding;
//! - the pair's last chain back, something owed → post the next pair;
//! - the pair's last chain back, nothing owed → idle;
//! - a chain back while idle → a fault: the device returned something this
//!   driver never posted.
//!
//! Any number of notifications during a flush therefore cost one more pair,
//! not one each — and the kernel's pending-notify bit has already coalesced
//! those that arrived while the driver was not receiving.
//!
//! `main.rs` does what the returned [`Action`] says; it never decides on its
//! own whether to post.

// Only `main.rs`'s `not(test)`-gated paths reach most of this, so under
// `cargo test` (which drops `_start` and `main`) it would read as dead code.
#![cfg_attr(test, allow(dead_code))]

/// Chains in one flush pair: the transfer and the flush.
pub const CHAINS_PER_PAIR: u8 = 2;

/// What the caller must do after an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Nothing to post.
    None,
    /// Post one pair and notify the device once.
    Post,
}

/// A chain came back that this machine was not waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unexpected;

/// Where the flush is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flush {
    /// Nothing in flight, nothing owed.
    Idle,
    /// A pair is in flight.
    InFlight {
        /// Its chains not yet back from the device: `1..=CHAINS_PER_PAIR`.
        left: u8,
        /// A notification arrived since it was posted: one more is owed.
        dirty: bool,
    },
}

impl Flush {
    /// A machine with nothing in flight.
    pub const fn new() -> Self {
        Flush::Idle
    }

    /// The state a freshly posted pair puts the machine in.
    const fn posted() -> Self {
        Flush::InFlight {
            left: CHAINS_PER_PAIR,
            dirty: false,
        }
    }

    /// TTY asked for a flush.
    pub fn on_notify(&mut self) -> Action {
        match *self {
            Flush::Idle => {
                *self = Self::posted();
                Action::Post
            }
            Flush::InFlight { left, .. } => {
                *self = Flush::InFlight { left, dirty: true };
                Action::None
            }
        }
    }

    /// One chain of the pair in flight came back from the device.
    ///
    /// `Err` when nothing was in flight; the state is then left as it was.
    /// When the pair is done, [`Action::Post`] if a notification arrived
    /// meanwhile — the machine is then in flight again — and
    /// [`Action::None`] otherwise.
    pub fn on_complete(&mut self) -> Result<Action, Unexpected> {
        match *self {
            Flush::Idle => Err(Unexpected),
            Flush::InFlight { left, dirty } if left > 1 => {
                *self = Flush::InFlight {
                    left: left.saturating_sub(1),
                    dirty,
                };
                Ok(Action::None)
            }
            Flush::InFlight { dirty: true, .. } => {
                *self = Self::posted();
                Ok(Action::Post)
            }
            Flush::InFlight { dirty: false, .. } => {
                *self = Flush::Idle;
                Ok(Action::None)
            }
        }
    }

    /// Whether the last [`Self::on_complete`] that returned `Ok` finished a
    /// pair — i.e. whether this completion is the end of one. Asked by the
    /// caller **before** `on_complete`, to count finished pairs.
    pub const fn completes_pair(&self) -> bool {
        matches!(*self, Flush::InFlight { left: 1, .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_and_asked_posts() {
        let mut f = Flush::new();
        assert_eq!(f, Flush::Idle);
        assert_eq!(f.on_notify(), Action::Post);
        assert_eq!(
            f,
            Flush::InFlight {
                left: 2,
                dirty: false
            }
        );
    }

    #[test]
    fn in_flight_and_asked_owes_one_and_posts_nothing() {
        let mut f = Flush::new();
        f.on_notify();
        assert_eq!(f.on_notify(), Action::None);
        assert_eq!(f.on_notify(), Action::None, "a third ask owes no more");
        assert_eq!(
            f,
            Flush::InFlight {
                left: 2,
                dirty: true
            }
        );
    }

    #[test]
    fn a_pair_without_a_debt_ends_idle() {
        let mut f = Flush::new();
        f.on_notify();
        assert!(!f.completes_pair());
        assert_eq!(f.on_complete(), Ok(Action::None));
        assert_eq!(
            f,
            Flush::InFlight {
                left: 1,
                dirty: false
            }
        );
        assert!(f.completes_pair());
        assert_eq!(f.on_complete(), Ok(Action::None));
        assert_eq!(f, Flush::Idle);
    }

    #[test]
    fn a_pair_with_a_debt_posts_the_next() {
        let mut f = Flush::new();
        f.on_notify();
        f.on_complete().unwrap();
        // Asked between the two completions: still owed.
        assert_eq!(f.on_notify(), Action::None);
        assert_eq!(f.on_complete(), Ok(Action::Post));
        assert_eq!(
            f,
            Flush::InFlight {
                left: 2,
                dirty: false
            }
        );
        // And that one, with nothing owed, ends idle.
        f.on_complete().unwrap();
        assert_eq!(f.on_complete(), Ok(Action::None));
        assert_eq!(f, Flush::Idle);
    }

    #[test]
    fn a_debt_taken_before_the_first_completion_is_kept() {
        let mut f = Flush::new();
        f.on_notify();
        f.on_notify();
        assert_eq!(f.on_complete(), Ok(Action::None));
        assert_eq!(f.on_complete(), Ok(Action::Post));
    }

    #[test]
    fn a_completion_while_idle_is_a_fault_and_changes_nothing() {
        let mut f = Flush::new();
        assert_eq!(f.on_complete(), Err(Unexpected));
        assert_eq!(f, Flush::Idle);
        // After a finished pair, too.
        f.on_notify();
        f.on_complete().unwrap();
        f.on_complete().unwrap();
        assert_eq!(f.on_complete(), Err(Unexpected));
        assert_eq!(f, Flush::Idle);
    }

    #[test]
    fn completes_pair_is_false_when_idle() {
        assert!(!Flush::new().completes_pair());
    }
}
