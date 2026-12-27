/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors */
/*
 * minix.rs `fds` -- the descriptor model from C (slice 7.1, spec X11).
 *
 * The proof that descriptors behave through the C library as they do through
 * raw IPC: a forked child has its parent's descriptors and shares their
 * offsets, dup / dup2 / dup3 / fcntl make and mark them, and a descriptor
 * marked close-on-exec is gone in the image an execve starts. Nothing here is
 * minix.rs-specific -- it is <unistd.h> and <fcntl.h> as any POSIX program
 * uses them.
 *
 * TWO MODES.
 *
 *   fds                         the proof: eight steps, a line each (below).
 *   fds check <+N|-N> ...       the judge an exec'd image runs: every `+N`
 *                               must be an OPEN descriptor, every `-N` a
 *                               CLOSED one. Exec'd by step 8 here, and by the
 *                               battery's `fd.cloexec` probe by raw IPC.
 *
 * Both are exec'd ONCE a boot by the proof battery (userland/battery), out of
 * the filesystem (/bin/fds), after the battery's rotation has ended and been
 * reaped. Neither is a rotation entry: the proof forks, and the rotation's
 * fork slots are named by boot markers. The proof holds two fork slots at its
 * widest, its own and one child's.
 *
 * THE PROOF, in this order, and the line each step earns (fd 1). The number is
 * the step's, and the program's exit status when that step is the one that
 * failed:
 *
 *   1. inherit   Opens /etc/scratch (truncating it) and forks. The child
 *                writes five bytes through the descriptor it was born with
 *                and exits; the parent reaps it and asks
 *                lseek(fd, 0, SEEK_CUR) of a descriptor it has not touched
 *                since the open:
 *
 *                  minix.rs fds: inherit ok off=5
 *
 *   2. dup       dup() answers another descriptor for the same open file:
 *                four bytes read through the copy move the original's offset
 *                to 4, and the copy still reads after the original is closed.
 *
 *                  minix.rs fds: dup ok
 *
 *   3. dup2      dup2() onto an OPEN descriptor replaces it -- the target
 *                answers the source's offset, not its own -- dup2(fd, fd)
 *                answers fd and changes nothing, and dup2(fd, -1) is
 *                -1/EBADF: a target that is no descriptor is refused, never
 *                read as "any free one".
 *
 *                  minix.rs fds: dup2 ok
 *
 *   4. dup3      dup3(.., O_CLOEXEC) marks the copy close-on-exec and leaves
 *                the source unmarked; dup3(fd, fd, 0) is EINVAL.
 *
 *                  minix.rs fds: dup3 ok
 *
 *   5. dupfd     fcntl(F_DUPFD, 10) lands at or above 10, unmarked, on the
 *                same open file.
 *
 *                  minix.rs fds: dupfd ok
 *
 *   6. setfd     F_GETFD is 0 on a fresh descriptor, FD_CLOEXEC after
 *                F_SETFD set it, 0 again after F_SETFD cleared it.
 *
 *                  minix.rs fds: setfd ok
 *
 *   7. getfl     F_GETFL reports the access mode each of three descriptors
 *                was opened with: O_RDONLY, O_WRONLY, O_RDWR.
 *
 *                  minix.rs fds: getfl ok
 *
 *   8. cloexec   Opens one descriptor plain and one with O_CLOEXEC, forks,
 *                and the child execve()s this program as
 *                `fds check +<plain> -<cloexec>`. The parent waitpid()s for
 *                it by pid and requires a normal exit, code 0:
 *
 *                  minix.rs fds: cloexec ok
 *
 * It stops at the first failed step. Steps 2 to 7 need dup and fcntl from the
 * C library: built against a library that has neither, the whole run is
 *
 *   minix.rs fds: inherit ok off=5
 *   minix.rs fds: dup FAIL dup rc=-1 errno=38
 *
 * and exit status 2 -- a line and a status, not a crash and not a hang.
 *
 * THE JUDGE. `check` uses NEITHER fcntl NOR dup, so it gives the same verdict
 * whatever the C library implements: it asks write(fd, buf, 0) of each
 * descriptor. A write of no bytes moves nothing and prints nothing; VFS still
 * judges the descriptor first, so the answer is 0 for a descriptor open for
 * writing and -1/EBADF for one that is not open. THE CONSEQUENCE: A `+N`
 * DESCRIPTOR MUST BE OPEN FOR WRITING. VFS judges the access mode before the
 * length, so a read-only descriptor answers EBADF too and would be read as
 * closed; both callers open theirs O_RDWR.
 *
 * The sign is part of the argument, so that which descriptors must have
 * survived is said by each argument and not by its position: `+7 -8 -9`.
 * Every argument is parsed before any descriptor is judged. It prints nothing
 * when every descriptor is as it should be -- its exit status is the verdict,
 * and the caller prints the line -- and closes the `+` descriptors it was
 * handed before it exits 0.
 *
 * EXIT STATUS of the proof: 0 only when all eight steps passed and every line
 * was written; 1..8 the step that failed, EXIT_OUTPUT a line that could not
 * be written. Of the judge: 0, or CHECK_USAGE for arguments it cannot read,
 * or CHECK_BASE + i where argv[i] is the first descriptor that was not as its
 * sign says. The two ranges do not meet, and neither holds the 69 the battery
 * exits a child with whose exec was refused.
 *
 * OUTPUT: ONE write(2) PER LINE, NO STDIO AT ALL. Each line is put together
 * in a buffer on the stack and sent whole, so no line is torn by another
 * process writing to the same console, and nothing is buffered across a
 * fork(): a child is a copy of its parent's memory, a stdio buffer included
 * (spawn.c has the long form). The children call _exit(), never exit().
 *
 * FAILURE. Every line for something that went wrong holds the word FAIL and
 * is on the forbidden list (tests/qemu-boot.forbidden); the families are
 *
 *   minix.rs fds: inherit FAIL <what> rc=<n> errno=<n>
 *   minix.rs fds: dup FAIL <what> rc=<n> errno=<n>
 *   minix.rs fds: dup2 FAIL <what> rc=<n> errno=<n>
 *   minix.rs fds: dup3 FAIL <what> rc=<n> errno=<n>
 *   minix.rs fds: dupfd FAIL <what> rc=<n> errno=<n>
 *   minix.rs fds: setfd FAIL <what> rc=<n> errno=<n>
 *   minix.rs fds: getfl FAIL <what> rc=<n> errno=<n>
 *   minix.rs fds: cloexec FAIL <what> rc=<n> errno=<n>
 *   minix.rs fds: check FAIL <what> rc=<n> errno=<n>      (the judge, fd 2)
 *
 * `what` names the call inside the step that answered wrong, `rc` is what it
 * returned -- for `wait`, the status word, and for the judge's `arg<i>`, what
 * the write of no bytes answered -- and `errno` what it left.
 */

#include <errno.h>
#include <fcntl.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

/* Where this program is installed: kernel-shared's ROOTFS_FDS_PATH, spelled
 * out because no C header carries the root filesystem's paths. */
static const char fds_path[] = "/bin/fds";

/* The battery's scratch file (ROOTFS_SCRATCH_PATH): the one file on the image
 * that is a proof's to write to. It ships empty and is left empty. */
static const char scratch_path[] = "/etc/scratch";

/* A file with contents to read (ROOTFS_MOTD_PATH), longer than the eight
 * bytes the dup steps read. */
static const char motd_path[] = "/etc/motd";

/* What step 1's child writes. Its length is the offset the parent then reads
 * back and the `off=` of the line: one constant on both sides of the fork. */
static const char inherit_text[] = "child";
#define INHERIT_LEN (sizeof inherit_text - 1)

/* The dup steps read the file in halves of this many bytes. */
#define HALF 4

/* Step 5's floor: above every descriptor this program holds at once. */
#define DUPFD_FLOOR 10

/* The proof's exit statuses: the number of the step that failed. */
#define STEP_INHERIT 1
#define STEP_DUP 2
#define STEP_DUP2 3
#define STEP_DUP3 4
#define STEP_DUPFD 5
#define STEP_SETFD 6
#define STEP_GETFL 7
#define STEP_CLOEXEC 8
/* A line that could not be written whole. */
#define EXIT_OUTPUT 9

/* The judge's exit statuses. CHECK_BASE + i for argv[i], i >= 2. */
#define CHECK_USAGE 100
#define CHECK_BASE 100
/* More arguments than this is CHECK_USAGE: CHECK_BASE + i must stay a status
 * byte. Far more than any caller hands it. */
#define CHECK_ARGC_MAX 64

/* A child's exit statuses when it could not do its part. Not 0, and not a
 * status the judge exits with. */
#define CHILD_WRITE_FAILED 90
#define CHILD_EXEC_RETURNED 91

/* Longest line sent whole. Every line here is under 80 bytes. */
#define LINE_LEN 128

/* Set when a line could not be put together or written whole: the exit
 * status then says so, since a line that never came cannot. */
static int output_failed;

/* A line being put together. */
struct line {
	char text[LINE_LEN];
	size_t len;
	int overflowed;
};

static void put(struct line *l, const char *s)
{
	size_t n = strlen(s);

	if (n > sizeof l->text - l->len) {
		l->overflowed = 1;
		return;
	}
	memcpy(l->text + l->len, s, n);
	l->len += n;
}

/* A number in decimal, signed. */
static void put_num(struct line *l, long v)
{
	char digits[24];
	size_t at = sizeof digits;
	unsigned long u = v < 0 ? 0UL - (unsigned long)v : (unsigned long)v;

	digits[--at] = '\0';
	do {
		digits[--at] = (char)('0' + u % 10);
		u /= 10;
	} while (u != 0);
	if (v < 0)
		digits[--at] = '-';
	put(l, digits + at);
}

/* Send the line to `fd` in ONE write (the header comment has why). */
static void send_line(struct line *l, int fd)
{
	put(l, "\n");
	if (l->overflowed ||
	    write(fd, l->text, l->len) != (ssize_t)l->len)
		output_failed = 1;
}

/* `minix.rs fds: <step> ok`, with ` <key>=<value>` when there is a key. */
static void say_ok(const char *step, const char *key, long value)
{
	struct line l = { .len = 0 };

	put(&l, "minix.rs fds: ");
	put(&l, step);
	put(&l, " ok");
	if (key != NULL) {
		put(&l, " ");
		put(&l, key);
		put(&l, "=");
		put_num(&l, value);
	}
	send_line(&l, STDOUT_FILENO);
}

/* `minix.rs fds: <step> FAIL <what> rc=<rc> errno=<err>`, on `fd`. */
static void say_fail_on(int fd, const char *step, const char *what, long rc,
			int err)
{
	struct line l = { .len = 0 };

	put(&l, "minix.rs fds: ");
	put(&l, step);
	put(&l, " FAIL ");
	put(&l, what);
	put(&l, " rc=");
	put_num(&l, rc);
	put(&l, " errno=");
	put_num(&l, err);
	send_line(&l, fd);
}

/* A step's FAIL line, on fd 1 with the step lines. Call it with errno as the
 * failed call left it; returns 1, so a step can `return fail(...)`. */
static int fail(const char *step, const char *what, long rc)
{
	say_fail_on(STDOUT_FILENO, step, what, rc, errno);
	return 1;
}

/* Close what a step opened, on every path. A negative number is a descriptor
 * that was never opened. */
static void shut(int fd)
{
	if (fd >= 0)
		(void)close(fd);
}

/* Require lseek(fd, 0, SEEK_CUR) to answer `want`. */
static int at_offset(const char *step, const char *what, int fd, off_t want)
{
	off_t off;

	errno = 0;
	off = lseek(fd, 0, SEEK_CUR);
	if (off != want)
		return fail(step, what, (long)off);
	return 0;
}

/* Read HALF bytes through `fd` and require them to be `want`. */
static int reads(const char *step, const char *what, int fd, const char *want)
{
	char got[HALF];
	ssize_t n;

	errno = 0;
	n = read(fd, got, HALF);
	if (n != HALF || memcmp(got, want, HALF) != 0)
		return fail(step, what, (long)n);
	return 0;
}

/* The first 2 * HALF bytes of the file the dup steps read, through an open
 * file of its own. */
static int reference(const char *step, char *first)
{
	ssize_t n;
	int fd;

	errno = 0;
	fd = open(motd_path, O_RDONLY);
	if (fd < 0)
		return fail(step, "open-reference", fd);
	errno = 0;
	n = read(fd, first, 2 * HALF);
	if (n != 2 * HALF) {
		(void)fail(step, "read-reference", (long)n);
		shut(fd);
		return 1;
	}
	shut(fd);
	return 0;
}

/* Step 1: a forked child writes through a descriptor it inherited, and the
 * parent's offset moves. */
static int step_inherit(void)
{
	int status = 0;
	pid_t child, got;
	int bad = 1;
	int fd;

	errno = 0;
	fd = open(scratch_path, O_RDWR | O_TRUNC);
	if (fd < 0)
		return fail("inherit", "open", fd);

	errno = 0;
	child = fork();
	if (child < 0) {
		(void)fail("inherit", "fork", (long)child);
		goto out;
	}
	if (child == 0) {
		/* The child. `fd` is a number it never opened. */
		ssize_t n;

		errno = 0;
		n = write(fd, inherit_text, INHERIT_LEN);
		if (n != (ssize_t)INHERIT_LEN) {
			(void)fail("inherit", "child-write", (long)n);
			_exit(CHILD_WRITE_FAILED);
		}
		_exit(0);
	}

	errno = 0;
	got = waitpid(child, &status, 0);
	if (got != child) {
		(void)fail("inherit", "waitpid", (long)got);
		goto out;
	}
	if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
		errno = 0;
		(void)fail("inherit", "wait", (long)status);
		goto out;
	}
	if (at_offset("inherit", "lseek", fd, (off_t)INHERIT_LEN))
		goto out;
	bad = 0;
out:
	shut(fd);
	/* Leave the scratch file as it shipped: empty. */
	errno = 0;
	fd = open(scratch_path, O_RDWR | O_TRUNC);
	if (fd < 0)
		return bad ? 1 : fail("inherit", "restore", fd);
	shut(fd);
	if (!bad)
		say_ok("inherit", "off", (long)INHERIT_LEN);
	return bad;
}

/* Step 2: dup(). */
static int step_dup(void)
{
	char first[2 * HALF];
	int fd = -1, copy = -1;
	int bad = 1;

	if (reference("dup", first))
		return 1;
	errno = 0;
	fd = open(motd_path, O_RDONLY);
	if (fd < 0)
		return fail("dup", "open", fd);

	errno = 0;
	copy = dup(fd);
	if (copy < 0 || copy == fd) {
		(void)fail("dup", "dup", copy);
		goto out;
	}
	if (reads("dup", "read-copy", copy, first) ||
	    at_offset("dup", "shared-offset", fd, HALF))
		goto out;

	errno = 0;
	if (close(fd) != 0) {
		(void)fail("dup", "close-original", -1);
		fd = -1;
		goto out;
	}
	fd = -1;
	if (reads("dup", "read-after-close", copy, first + HALF))
		goto out;
	bad = 0;
out:
	shut(copy);
	shut(fd);
	if (!bad)
		say_ok("dup", NULL, 0);
	return bad;
}

/* Step 3: dup2() onto an open descriptor, onto itself, and onto -1. */
static int step_dup2(void)
{
	char first[2 * HALF];
	int fd = -1, target = -1;
	int bad = 1;
	int rc;

	if (reference("dup2", first))
		return 1;
	errno = 0;
	fd = open(motd_path, O_RDONLY);
	if (fd < 0)
		return fail("dup2", "open", fd);
	if (reads("dup2", "read", fd, first))
		goto out;

	/* An open file of its own, at offset 0 -- until it is replaced. */
	errno = 0;
	target = open(motd_path, O_RDONLY);
	if (target < 0) {
		(void)fail("dup2", "open-target", target);
		goto out;
	}
	if (at_offset("dup2", "target-offset", target, 0))
		goto out;

	errno = 0;
	rc = dup2(fd, target);
	if (rc != target) {
		(void)fail("dup2", "dup2", rc);
		goto out;
	}
	if (at_offset("dup2", "dup2-offset", target, HALF))
		goto out;

	errno = 0;
	rc = dup2(fd, fd);
	if (rc != fd) {
		(void)fail("dup2", "dup2-self", rc);
		goto out;
	}
	if (at_offset("dup2", "self-offset", fd, HALF))
		goto out;

	/* A target that is no descriptor. The C library passes it on -- as
	 * dup3(fd, -1, 0) -- and VFS_DUP has no value meaning "the lowest free
	 * one": -1 is out of range like any other, so this must not behave as
	 * dup(fd) does. A descriptor that came back is closed again. */
	errno = 0;
	rc = dup2(fd, -1);
	if (rc != -1 || errno != EBADF) {
		(void)fail("dup2", "dup2-minus1", rc);
		shut(rc);
		goto out;
	}
	bad = 0;
out:
	shut(target);
	shut(fd);
	if (!bad)
		say_ok("dup2", NULL, 0);
	return bad;
}

/* Step 4: dup3() with O_CLOEXEC, and its one refusal. */
static int step_dup3(void)
{
	int fd = -1, target = -1;
	int bad = 1;
	int rc;

	errno = 0;
	fd = open(motd_path, O_RDONLY);
	if (fd < 0)
		return fail("dup3", "open", fd);
	errno = 0;
	target = open(motd_path, O_RDONLY);
	if (target < 0) {
		(void)fail("dup3", "open-target", target);
		goto out;
	}

	errno = 0;
	rc = dup3(fd, target, O_CLOEXEC);
	if (rc != target) {
		(void)fail("dup3", "dup3", rc);
		goto out;
	}
	errno = 0;
	rc = fcntl(target, F_GETFD);
	if (rc != FD_CLOEXEC) {
		(void)fail("dup3", "getfd-copy", rc);
		goto out;
	}
	errno = 0;
	rc = fcntl(fd, F_GETFD);
	if (rc != 0) {
		(void)fail("dup3", "getfd-source", rc);
		goto out;
	}

	errno = 0;
	rc = dup3(fd, fd, 0);
	if (rc != -1 || errno != EINVAL) {
		(void)fail("dup3", "dup3-self", rc);
		goto out;
	}
	bad = 0;
out:
	shut(target);
	shut(fd);
	if (!bad)
		say_ok("dup3", NULL, 0);
	return bad;
}

/* Step 5: fcntl(F_DUPFD) with a floor. */
static int step_dupfd(void)
{
	char first[2 * HALF];
	int fd = -1, copy = -1;
	int bad = 1;
	int rc;

	if (reference("dupfd", first))
		return 1;
	errno = 0;
	fd = open(motd_path, O_RDONLY);
	if (fd < 0)
		return fail("dupfd", "open", fd);

	errno = 0;
	copy = fcntl(fd, F_DUPFD, DUPFD_FLOOR);
	if (copy < DUPFD_FLOOR) {
		(void)fail("dupfd", "dupfd", copy);
		goto out;
	}
	errno = 0;
	rc = fcntl(copy, F_GETFD);
	if (rc != 0) {
		(void)fail("dupfd", "getfd", rc);
		goto out;
	}
	if (reads("dupfd", "read", fd, first) ||
	    at_offset("dupfd", "shared-offset", copy, HALF))
		goto out;
	bad = 0;
out:
	shut(copy);
	shut(fd);
	if (!bad)
		say_ok("dupfd", NULL, 0);
	return bad;
}

/* Step 6: F_GETFD and F_SETFD. */
static int step_setfd(void)
{
	int bad = 1;
	int fd, rc;

	errno = 0;
	fd = open(motd_path, O_RDONLY);
	if (fd < 0)
		return fail("setfd", "open", fd);

	errno = 0;
	rc = fcntl(fd, F_GETFD);
	if (rc != 0) {
		(void)fail("setfd", "getfd-fresh", rc);
		goto out;
	}
	errno = 0;
	rc = fcntl(fd, F_SETFD, FD_CLOEXEC);
	if (rc != 0) {
		(void)fail("setfd", "setfd", rc);
		goto out;
	}
	errno = 0;
	rc = fcntl(fd, F_GETFD);
	if (rc != FD_CLOEXEC) {
		(void)fail("setfd", "getfd-set", rc);
		goto out;
	}
	errno = 0;
	rc = fcntl(fd, F_SETFD, 0);
	if (rc != 0) {
		(void)fail("setfd", "setfd-clear", rc);
		goto out;
	}
	errno = 0;
	rc = fcntl(fd, F_GETFD);
	if (rc != 0) {
		(void)fail("setfd", "getfd-cleared", rc);
		goto out;
	}
	bad = 0;
out:
	shut(fd);
	if (!bad)
		say_ok("setfd", NULL, 0);
	return bad;
}

/* One descriptor of step 7: open `path` with `mode` and require F_GETFL to
 * report that access mode. */
static int getfl_is(const char *what, const char *path, int mode)
{
	int fd, rc;

	errno = 0;
	fd = open(path, mode);
	if (fd < 0)
		return fail("getfl", "open", fd);
	errno = 0;
	rc = fcntl(fd, F_GETFL);
	if (rc < 0 || (rc & O_ACCMODE) != mode) {
		(void)fail("getfl", what, rc);
		shut(fd);
		return 1;
	}
	shut(fd);
	return 0;
}

/* Step 7: F_GETFL. */
static int step_getfl(void)
{
	if (getfl_is("rdonly", motd_path, O_RDONLY) ||
	    getfl_is("wronly", scratch_path, O_WRONLY) ||
	    getfl_is("rdwr", scratch_path, O_RDWR))
		return 1;
	say_ok("getfl", NULL, 0);
	return 0;
}

/* Write `sign` and `fd` in decimal into `arg`, NUL-terminated: one argument
 * of the judge. `arg` holds 16 bytes, which is a sign and any int. */
static void check_arg(char *arg, char sign, int fd)
{
	struct line l = { .len = 0 };

	put_num(&l, fd);
	arg[0] = sign;
	memcpy(arg + 1, l.text, l.len);
	arg[1 + l.len] = '\0';
}

/* Step 8: a descriptor opened O_CLOEXEC is closed in an exec'd image, and
 * one opened without it is not. */
static int step_cloexec(void)
{
	static char *const envp[] = { NULL };
	char kept_arg[16], gone_arg[16];
	char *argv[5];
	int kept = -1, gone = -1;
	int status = 0;
	pid_t child, got;
	int bad = 1;

	/* O_RDWR, both: the judge asks a write of each (the header comment). */
	errno = 0;
	kept = open(scratch_path, O_RDWR);
	if (kept < 0)
		return fail("cloexec", "open", kept);
	errno = 0;
	gone = open(scratch_path, O_RDWR | O_CLOEXEC);
	if (gone < 0) {
		(void)fail("cloexec", "open-cloexec", gone);
		goto out;
	}

	check_arg(kept_arg, '+', kept);
	check_arg(gone_arg, '-', gone);
	argv[0] = "fds";
	argv[1] = "check";
	argv[2] = kept_arg;
	argv[3] = gone_arg;
	argv[4] = NULL;

	errno = 0;
	child = fork();
	if (child < 0) {
		(void)fail("cloexec", "fork", (long)child);
		goto out;
	}
	if (child == 0) {
		errno = 0;
		execve(fds_path, argv, envp);
		/* Only a refused exec comes back. */
		(void)fail("cloexec", "exec", -1);
		_exit(CHILD_EXEC_RETURNED);
	}

	errno = 0;
	got = waitpid(child, &status, 0);
	if (got != child) {
		(void)fail("cloexec", "waitpid", (long)got);
		goto out;
	}
	if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
		errno = 0;
		(void)fail("cloexec", "wait", (long)status);
		goto out;
	}
	bad = 0;
out:
	shut(gone);
	shut(kept);
	if (!bad)
		say_ok("cloexec", NULL, 0);
	return bad;
}

/* Read one argument of the judge: a sign and a descriptor number in decimal,
 * nothing else. Returns 0 and fills *sign and *fd, or -1. */
static int parse_check_arg(const char *arg, char *sign, int *fd)
{
	long v = 0;
	size_t i;

	if (arg[0] != '+' && arg[0] != '-')
		return -1;
	if (arg[1] == '\0')
		return -1;
	for (i = 1; arg[i] != '\0'; i++) {
		if (arg[i] < '0' || arg[i] > '9')
			return -1;
		v = v * 10 + (arg[i] - '0');
		/* No descriptor is this large, and no long overflows here. */
		if (v > 1000000)
			return -1;
	}
	*sign = arg[0];
	*fd = (int)v;
	return 0;
}

/* The judge. argv[2..] are the descriptors and what each must be. */
static int check(int argc, char **argv)
{
	char sign;
	int fd, i;

	if (argc < 3 || argc > CHECK_ARGC_MAX) {
		say_fail_on(STDERR_FILENO, "check", "usage", argc, 0);
		return CHECK_USAGE;
	}
	/* Every argument is read before any descriptor is judged. */
	for (i = 2; i < argc; i++) {
		if (parse_check_arg(argv[i], &sign, &fd) != 0) {
			say_fail_on(STDERR_FILENO, "check", "usage", i, 0);
			return CHECK_USAGE;
		}
	}

	for (i = 2; i < argc; i++) {
		char what[16] = "arg";
		struct line l = { .len = 0 };
		ssize_t n;
		int err;
		int ok;

		(void)parse_check_arg(argv[i], &sign, &fd);
		/* A write of no bytes: 0 through a descriptor open for
		 * writing, EBADF through one that is not open. The buffer is
		 * a real address all the same. */
		errno = 0;
		n = write(fd, &sign, 0);
		err = errno;
		if (sign == '+')
			ok = n == 0;
		else
			ok = n == -1 && err == EBADF;
		if (ok)
			continue;

		/* On fd 2, which may itself be what was wrongly closed: the
		 * exit status is the verdict, this line is the detail. */
		put_num(&l, i);
		memcpy(what + 3, l.text, l.len);
		what[3 + l.len] = '\0';
		say_fail_on(STDERR_FILENO, "check", what, (long)n, err);
		return CHECK_BASE + i;
	}

	/* Leave nothing open behind: the `+` descriptors are this process's
	 * now, and a process that exits holding the last reference to an open
	 * file makes VFS say so. */
	for (i = 2; i < argc; i++) {
		(void)parse_check_arg(argv[i], &sign, &fd);
		if (sign == '+')
			(void)close(fd);
	}
	return 0;
}

int main(int argc, char **argv)
{
	static int (*const steps[])(void) = {
		step_inherit, step_dup,   step_dup2,  step_dup3,
		step_dupfd,   step_setfd, step_getfl, step_cloexec,
	};
	size_t i;

	_Static_assert(sizeof steps / sizeof steps[0] == STEP_CLOEXEC,
		       "one STEP_* number per step, and cloexec is the last");
	_Static_assert(STEP_INHERIT == 1 && STEP_DUP == 2 && STEP_DUP2 == 3 &&
		       STEP_DUP3 == 4 && STEP_DUPFD == 5 && STEP_SETFD == 6 &&
		       STEP_GETFL == 7 && STEP_CLOEXEC == 8 && EXIT_OUTPUT == 9,
		       "the exit statuses the header comment lists");

	if (argc > 1) {
		if (strcmp(argv[1], "check") == 0)
			return check(argc, argv);
		say_fail_on(STDERR_FILENO, "check", "usage", argc, 0);
		return CHECK_USAGE;
	}

	/* steps[i] is step i + 1: the STEP_* numbers, in order. */
	for (i = 0; i < sizeof steps / sizeof steps[0]; i++) {
		if (steps[i]() != 0)
			return (int)i + 1;
	}
	return output_failed ? EXIT_OUTPUT : 0;
}
