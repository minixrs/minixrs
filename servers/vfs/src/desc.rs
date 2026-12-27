// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! Request parsing for the four descriptor requests of slice 7.1: `VFS_DUP`,
//! `VFS_FCNTL`, `VFS_PM_FORK` and `VFS_PM_EXEC`.
//!
//! A sibling of `rw.rs` and `open.rs`, in their shape: every function here is a
//! total read of fixed-offset scalars out of a payload, so it carries unit
//! tests, and the IPC lives in `main.rs`.
//!
//! ## Parsing only — the judging is `fd.rs`'s
//!
//! Nothing here validates. `rw.rs` and `open.rs` each own a `validate` because
//! a length or a path can be judged on its own; every rule these four requests
//! have is a rule about a **descriptor row** — is the source open, is the
//! target in range, is anything free at or above the floor — and the row is
//! `fd.rs`'s. So the errnos and their precedence live there (`fd::dup_in`,
//! `fd::fcntl_in`, `fd::pm_fork_in`, `fd::exec_in`), next to the table they are
//! decided against, and a handler in `main.rs` is a parse, one call and a
//! reply.
//!
//! ## A field is handed over at the width it arrived
//!
//! [`FcntlRequest::arg`] stays a `u64`. Narrowing it here would turn a floor of
//! `1 << 32` into `0` — a refusal into a success — before the one function
//! that range-checks it ever saw the value the client sent.
//!
//! ## Whose row
//!
//! `VFS_DUP` and `VFS_FCNTL` have **no field naming a process**: the row is the
//! caller's own, found from the kernel-stamped `m_source`, and there must never
//! be a field for it. Only the two PM-only requests carry endpoints in the
//! payload, and `main.rs` answers `EPERM` before it parses one from anybody but
//! PM.

use minixrs_kernel_shared::Message;
use minixrs_kernel_shared::callnr::{
    VFS_DUP_FLAGS_OFF, VFS_DUP_NEWFD_OFF, VFS_FCNTL_ARG_OFF, VFS_FCNTL_CMD_OFF, VFS_FD_OFF,
    VFS_PM_EXEC_PROC_OFF, VFS_PM_FORK_CHILD_OFF, VFS_PM_FORK_PARENT_OFF,
};
use minixrs_kernel_shared::endpoint::Endpoint;
use minixrs_server_rt::{rd_i32, rd_u64};

/// A parsed `VFS_DUP` request. Field-for-field the payload, with no
/// interpretation applied — `fd::dup_in` does that.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct DupRequest {
    /// The descriptor to duplicate.
    pub fd: i32,
    /// The target, or `-1` (`fd::DUP_LOWEST`) for the lowest free descriptor.
    pub newfd: i32,
    /// `0` or `O_CLOEXEC`.
    pub flags: i32,
}

/// A parsed `VFS_FCNTL` request. Field-for-field the payload.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct FcntlRequest {
    /// The descriptor the command is about.
    pub fd: i32,
    /// The command: one of `fcntl`'s `F_*`.
    pub cmd: i32,
    /// Its argument, all 64 bits of it — see the module note.
    pub arg: u64,
}

/// A parsed `VFS_PM_FORK` request: two endpoints, as PM sent them.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct ForkRequest {
    /// The forking process.
    pub parent: Endpoint,
    /// The process it created, still frozen.
    pub child: Endpoint,
}

/// Read a `VFS_DUP` request out of a message payload.
///
/// Total: every field is a fixed-offset scalar read that cannot fail, so a
/// malformed request becomes an invalid *value* that `fd::dup_in` refuses,
/// never a panic.
pub fn parse_dup(msg: &Message) -> DupRequest {
    DupRequest {
        fd: rd_i32(msg, VFS_FD_OFF),
        newfd: rd_i32(msg, VFS_DUP_NEWFD_OFF),
        flags: rd_i32(msg, VFS_DUP_FLAGS_OFF),
    }
}

/// Read a `VFS_FCNTL` request out of a message payload. Total, as
/// [`parse_dup`] is.
pub fn parse_fcntl(msg: &Message) -> FcntlRequest {
    FcntlRequest {
        fd: rd_i32(msg, VFS_FD_OFF),
        cmd: rd_i32(msg, VFS_FCNTL_CMD_OFF),
        arg: rd_u64(msg, VFS_FCNTL_ARG_OFF),
    }
}

/// Read a `VFS_PM_FORK` request out of a message payload. Total.
pub fn parse_pm_fork(msg: &Message) -> ForkRequest {
    ForkRequest {
        parent: rd_i32(msg, VFS_PM_FORK_PARENT_OFF),
        child: rd_i32(msg, VFS_PM_FORK_CHILD_OFF),
    }
}

/// Read a `VFS_PM_EXEC` request out of a message payload: the endpoint of the
/// process that has a new image. Total.
pub fn parse_pm_exec(msg: &Message) -> Endpoint {
    rd_i32(msg, VFS_PM_EXEC_PROC_OFF)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fd::{self, NR_FDS, Table};
    use minixrs_kernel_shared::endpoint::{ProcNr, endpoint_proc, make_endpoint};
    use minixrs_kernel_shared::error::{EBADF, EINVAL};
    use minixrs_kernel_shared::fcntl::{F_DUPFD, F_GETFD, F_SETFD, FD_CLOEXEC, O_CLOEXEC};
    use minixrs_server_rt::{wr_i32, wr_u64};

    fn empty() -> Message {
        Message {
            m_source: 0,
            m_type: 0,
            payload: [0u8; 96],
        }
    }

    fn dup_request(fd: i32, newfd: i32, flags: i32) -> Message {
        let mut m = empty();
        wr_i32(&mut m, VFS_FD_OFF, fd);
        wr_i32(&mut m, VFS_DUP_NEWFD_OFF, newfd);
        wr_i32(&mut m, VFS_DUP_FLAGS_OFF, flags);
        m
    }

    fn fcntl_request(fd: i32, cmd: i32, arg: u64) -> Message {
        let mut m = empty();
        wr_i32(&mut m, VFS_FD_OFF, fd);
        wr_i32(&mut m, VFS_FCNTL_CMD_OFF, cmd);
        wr_u64(&mut m, VFS_FCNTL_ARG_OFF, arg);
        m
    }

    #[test]
    fn parse_dup_reads_every_field_from_its_own_offset() {
        // Three distinct values, so a swapped pair of offsets would fail.
        assert_eq!(
            parse_dup(&dup_request(3, 9, O_CLOEXEC)),
            DupRequest {
                fd: 3,
                newfd: 9,
                flags: O_CLOEXEC,
            }
        );
    }

    #[test]
    fn parse_dup_keeps_the_sign_of_every_field() {
        // `-1` is plain `dup`'s target on the wire, and a negative source or
        // a negative flag word must reach `fd::dup_in` as what it is, not as
        // a large positive number that happens to be in range of something.
        assert_eq!(fd::DUP_LOWEST, -1, "the wire value of \"no target\"");
        assert_eq!(
            parse_dup(&dup_request(-1, -1, -1)),
            DupRequest {
                fd: -1,
                newfd: -1,
                flags: -1,
            }
        );
        assert_eq!(
            parse_dup(&dup_request(i32::MIN, i32::MIN, i32::MIN)),
            DupRequest {
                fd: i32::MIN,
                newfd: i32::MIN,
                flags: i32::MIN,
            }
        );
    }

    #[test]
    fn a_zeroed_dup_payload_is_dup3_of_descriptor_zero_onto_itself() {
        // A client that sent nothing asked for `dup3(0, 0, 0)` — NOT for plain
        // `dup(0)`: "lowest free" is `-1` on the wire, never the zero an
        // unfilled field holds. So it is refused, and nothing changes.
        let req = parse_dup(&empty());
        assert_eq!(
            req,
            DupRequest {
                fd: 0,
                newfd: 0,
                flags: 0,
            }
        );
        let mut t = Table::new();
        assert_eq!(
            fd::dup_in(&mut t, 0, req.fd, req.newfd, req.flags),
            Err(EINVAL)
        );
        assert_eq!(t, Table::new());
    }

    #[test]
    fn parse_fcntl_reads_every_field_from_its_own_offset() {
        assert_eq!(
            parse_fcntl(&fcntl_request(4, F_SETFD, 0x1122_3344_5566_7788)),
            FcntlRequest {
                fd: 4,
                cmd: F_SETFD,
                arg: 0x1122_3344_5566_7788,
            }
        );
        // The command and the descriptor are not the same four bytes.
        assert_eq!(
            parse_fcntl(&fcntl_request(-1, i32::MIN, u64::MAX)),
            FcntlRequest {
                fd: -1,
                cmd: i32::MIN,
                arg: u64::MAX,
            }
        );
    }

    #[test]
    fn the_fcntl_argument_arrives_at_its_full_width() {
        // The module note's case, end to end: a floor (and a flag word) whose
        // LOW 32 bits are a perfectly good value and whose high bits are not
        // zero. Narrowed anywhere between the wire and the range check it
        // would be `F_DUPFD(0)` — a new descriptor — and `F_SETFD(FD_CLOEXEC)`.
        let high = 1u64 << 32;
        for (cmd, arg) in [
            (F_DUPFD, high),
            (F_DUPFD, high | 3),
            (F_DUPFD, NR_FDS as u64),
            (F_DUPFD, u64::MAX),
            (F_SETFD, high | FD_CLOEXEC as u64),
        ] {
            let req = parse_fcntl(&fcntl_request(1, cmd, arg));
            assert_eq!(req.arg, arg, "cmd {cmd} arg {arg:#x}");
            let mut t = Table::new();
            assert_eq!(
                fd::fcntl_in(&mut t, 0, req.fd, req.cmd, req.arg),
                Err(EINVAL),
                "cmd {cmd} arg {arg:#x}"
            );
            assert_eq!(t, Table::new(), "cmd {cmd} arg {arg:#x} changed something");
        }
    }

    #[test]
    fn a_zeroed_fcntl_payload_is_f_dupfd_of_descriptor_zero() {
        // `F_DUPFD` is command 0, so a client that sent nothing gets a copy of
        // its stdin at the lowest free descriptor. Harmless, and stated rather
        // than discovered: it is what the constants make of an empty message.
        let req = parse_fcntl(&empty());
        assert_eq!(
            req,
            FcntlRequest {
                fd: 0,
                cmd: F_DUPFD,
                arg: 0,
            }
        );
        let mut t = Table::new();
        assert_eq!(fd::fcntl_in(&mut t, 0, req.fd, req.cmd, req.arg), Ok(3));
    }

    #[test]
    fn a_parsed_request_on_a_closed_descriptor_is_ebadf_whatever_else_is_wrong() {
        // X6's precedence through the parser: the descriptor is not open AND
        // the command is unknown (or its argument is out of range).
        for (cmd, arg) in [(999, 0), (F_DUPFD, u64::MAX), (F_SETFD, 2), (F_GETFD, 0)] {
            let req = parse_fcntl(&fcntl_request(7, cmd, arg));
            let mut t = Table::new();
            assert_eq!(
                fd::fcntl_in(&mut t, 0, req.fd, req.cmd, req.arg),
                Err(EBADF),
                "cmd {cmd}"
            );
        }
    }

    #[test]
    fn parse_pm_fork_tells_the_parent_from_the_child() {
        // Two distinct endpoints with distinct generations: swapped offsets
        // would copy the child's (empty) row over the parent's.
        let parent = make_endpoint(3, ProcNr::new(20));
        let child = make_endpoint(5, ProcNr::new(21));
        let mut m = empty();
        wr_i32(&mut m, VFS_PM_FORK_PARENT_OFF, parent);
        wr_i32(&mut m, VFS_PM_FORK_CHILD_OFF, child);
        let req = parse_pm_fork(&m);
        assert_eq!(req, ForkRequest { parent, child });
        // What the handler does with them: the proc number, whatever the
        // generation.
        assert_eq!(endpoint_proc(req.parent).get(), 20);
        assert_eq!(endpoint_proc(req.child).get(), 21);
    }

    #[test]
    fn a_zeroed_pm_fork_payload_names_one_process_twice_and_is_refused() {
        let req = parse_pm_fork(&empty());
        assert_eq!(
            req,
            ForkRequest {
                parent: 0,
                child: 0,
            }
        );
        let mut t = Table::new();
        assert_eq!(
            fd::fork_in(
                &mut t,
                endpoint_proc(req.parent).get(),
                endpoint_proc(req.child).get()
            ),
            Err(EINVAL)
        );
        assert_eq!(t, Table::new());
    }

    #[test]
    fn parse_pm_exec_reads_the_endpoint() {
        let target = make_endpoint(7, ProcNr::new(22));
        let mut m = empty();
        wr_i32(&mut m, VFS_PM_EXEC_PROC_OFF, target);
        assert_eq!(parse_pm_exec(&m), target);
        assert_eq!(endpoint_proc(parse_pm_exec(&m)).get(), 22);
        // A negative endpoint — a kernel task's — survives the read, to be
        // refused by `fd::exec_in` for having no row.
        wr_i32(&mut m, VFS_PM_EXEC_PROC_OFF, -2);
        assert_eq!(parse_pm_exec(&m), -2);
    }
}
