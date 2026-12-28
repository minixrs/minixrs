/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors */
/*
 * minix.rs `spawn` -- processes from C (pre-Phase-7 chunk 8, spec P10).
 *
 * The proof that a C program can start another program with arguments and an
 * environment, wait for it by pid, and kill it: fork, execve, waitpid, kill,
 * getpid and getppid, each through the musl fork's shim onto PM. Nothing here
 * is minix.rs-specific -- it is <unistd.h>, <sys/wait.h> and <signal.h> as
 * any POSIX program uses them -- and the status words are read with the C
 * library's own W* macros, so the encoding PM writes is checked against the
 * one C expects.
 *
 * Exec'd ONCE a boot by the proof battery (userland/battery), out of the
 * filesystem (/bin/spawn), after the battery's rotation has ended and been
 * reaped. It is not a rotation entry: it forks, and the rotation's fork slots
 * are named by boot markers. It holds two fork slots at its widest -- its own
 * and one child's, A's and then B's, never both.
 *
 * WHAT IT DOES, in this order, and the line each step earns (fd 1):
 *
 *   1. Forks child A. A checks getppid() against the getpid() its parent took
 *      before the fork, then execve()s /bin/args with
 *      argv = {"args", "one", "two", "three"} and envp = {"MINIXRS_PROOF=1"}.
 *      `args` (userland/args) prints what arrived and exits with its argc.
 *      The parent waitpid()s for A BY PID and requires a normal exit, code 4:
 *
 *        minix.rs spawn: ppid ok
 *        minix.rs spawn: exited status=4
 *
 *      `ppid ok` is inferred, and soundly: A exits 4 only by becoming `args`,
 *      which it does only after its getppid() check passed.
 *
 *   2. Forks child B, which spins for ever. One waitpid(B, WNOHANG) must
 *      answer 0 -- a live child, nothing to reap, and no blocking:
 *
 *        minix.rs spawn: wnohang ok
 *
 *      The poll is on B and not on A, where spec P10 has it, ON PURPOSE: A may
 *      already have exited by the time its parent polls, and then the right
 *      answer is A's pid -- a race no marker can sit on. B cannot have
 *      exited.
 *
 *   3. kill(B, SIGTERM) must answer 0, and waitpid(B) must then hand back B
 *      with a status that says a signal ended it, SIGTERM:
 *
 *        minix.rs spawn: killed sig=15
 *
 *      The kill comes before the wait, so this is the "killed, then waited
 *      for" order; the "already waiting when the kill lands" order is PM's
 *      host tests'.
 *
 *   4. Five requests that must be refused, each as -1 and the one errno:
 *
 *        kill(B, 0)                          ESRCH   B has been reaped
 *        kill(1, SIGTERM)                    EPERM   init is not killable
 *        waitpid(1)                          ECHILD  init is not this process's child
 *        execve("worker", ...)               ENOENT  a relative path
 *        execve("/bin/args", {.., <4200>})   E2BIG   an argument past the limit
 *
 *        minix.rs spawn: denials ok n=5
 *
 *      Both refused execs leave this process running on its own image, which
 *      is the point of them: the line above is printed AFTER them, by the
 *      program that asked to be replaced.
 *
 * ORDERING.
 *
 *   - kill(B, 0) FOLLOWS THE REAP OF B DIRECTLY, AND NO LONGER HAS TO. PM
 *     takes a fork's pid from a counter that only steps forward, so a reaped
 *     pid is not handed to the next fork: "B's pid names no process" stays
 *     true until that counter has wrapped at 30000 and come round, whatever
 *     forks in between, here or anywhere. Step 4 still follows step 3 with no
 *     fork between them, and the kill of B's pid is still the first of its
 *     five; that order is kept as it was, not required.
 *   - The denials come LAST, after every fork: a refused exec that damaged
 *     this process would take only step 4's line with it. This one is a
 *     constraint.
 *
 * OUTPUT: ONE write(2) PER LINE, NO STDIO BUFFER. Each line is formatted
 * into a buffer on the stack and sent whole by say(), so no line is torn by
 * another process writing to the same console (args/main.c has what a line
 * sent in pieces looks like), and -- the reason it is not printf -- NOTHING
 * IS BUFFERED ACROSS A fork(). A child is a copy of its parent's memory,
 * stdout's buffer included: text the parent had printf'd and not yet flushed
 * would be printed again by the child's exit. With no buffer there is nothing
 * to flush before a fork and nothing to inherit. The children call _exit(),
 * never exit(), for the same reason.
 *
 * FAILURE. Every line for something that went wrong holds the word FAIL and
 * is on the forbidden list (tests/qemu-boot.forbidden); the families are
 *
 *   minix.rs spawn: fork FAIL child=<a|b> errno=<n>
 *   minix.rs spawn: ppid FAIL ppid=<n> want=<n>          (printed by A)
 *   minix.rs spawn: exec FAIL errno=<n>                  (printed by A)
 *   minix.rs spawn: exited FAIL rc=<n> errno=<n> status=0x<hex>
 *   minix.rs spawn: wnohang FAIL rc=<n> errno=<n> status=0x<hex>
 *   minix.rs spawn: kill FAIL rc=<n> errno=<n>
 *   minix.rs spawn: killed FAIL rc=<n> errno=<n> status=0x<hex>
 *   minix.rs spawn: denials FAIL <name> rc=<n> errno=<n>  (one per wrong one)
 *
 * and the program stops at the first failed step (step 4 runs all five of
 * its probes first). `rc` is what the call returned, `errno` what it left,
 * `status` the raw word waitpid stored, 0 if it stored none.
 *
 * EXIT STATUS: 0 only when all four steps passed and every line was written.
 * Otherwise the number of the step that failed, as EXIT_* below, which the
 * battery prints (`minix.rs battery: spawn FAIL status=0x<hex>`). A fork()
 * that fails is one of these, not a crash and not a hang: with a C library
 * that does not implement fork the whole run is
 *
 *   minix.rs spawn: fork FAIL child=a errno=38
 *
 * and exit status EXIT_FORK_A.
 */

#include <errno.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

/* Where `args` is installed: kernel-shared's ROOTFS_ARGS_PATH, spelled out
 * because no C header carries the root filesystem's paths. */
static const char args_path[] = "/bin/args";

/* A name with no leading slash. PM reads such a target as a boot-module name,
 * which no C caller means, and there is no working directory to resolve it
 * against: the C library refuses it, ENOENT. The name is `worker` because
 * that IS a boot module: were the library to pass it on, PM would exec it and
 * this process would become `worker`, so `denials ok` would never print. With
 * a name PM does not know (`args`), PM's own ENOENT would hide a missing
 * refusal. */
static const char args_relative[] = "worker";

/* What A hands `args`. Four arguments, so `args` exits 4. */
#define PROOF_ARGC 4

/* The exec limit: PM_EXEC_ARGS_MAX, the most an argument block may hold --
 * every argument and environment string with its NUL. Spelled out for the
 * same reason as the path: <minixrs/callnr.h> belongs to the C library's
 * build, not to a program's. */
#define EXEC_ARGS_MAX 4096

/* One argument that cannot fit any block: longer than the limit on its own.
 * Static, so 4200 bytes are not taken from the stack beside the C library's
 * own block buffer. */
#define BIG_ARG_LEN (EXEC_ARGS_MAX + 104)
static char big_arg[BIG_ARG_LEN + 1];

/* A's exit statuses when it could not become `args`. Neither is 4, and
 * neither is a status `args` itself exits with (0, 1, or its argc). */
#define CHILD_BAD_PPID 101
#define CHILD_EXEC_RETURNED 102

/* This program's exit statuses: the step that failed. */
#define EXIT_OUTPUT 1
#define EXIT_FORK_A 10
#define EXIT_WAIT_A 11
#define EXIT_FORK_B 12
#define EXIT_WNOHANG 13
#define EXIT_KILL 14
#define EXIT_WAIT_B 15
#define EXIT_DENIALS 16

/* The denials of step 4, counted. The `n=5` of the pass line is formatted
 * from the count of probes that passed, so a probe added without raising
 * this prints no `ok` line at all rather than a wrong number. */
#define DENIAL_PROBES 5

/* Longest line say() sends whole. Every line here is under 100 bytes. */
#define LINE_LEN 160

/* Set when a line could not be formatted or written whole: the exit status
 * then says so, since a line that never came cannot. */
static int output_failed;

/* Format one line and send it to fd 1 in ONE write (the header comment has
 * why). The format ends in its own newline. */
__attribute__((format(printf, 1, 2)))
static void say(const char *fmt, ...)
{
	char line[LINE_LEN];
	va_list ap;
	int n;

	va_start(ap, fmt);
	n = vsnprintf(line, sizeof line, fmt, ap);
	va_end(ap);
	if (n < 0 || (size_t)n >= sizeof line) {
		output_failed = 1;
		return;
	}
	if (write(STDOUT_FILENO, line, (size_t)n) != (ssize_t)n)
		output_failed = 1;
}

/* Step 1: child A becomes `args`, with arguments and an environment. */
static int step_exec_and_wait(void)
{
	static char *const argv[] = { "args", "one", "two", "three", NULL };
	static char *const envp[] = { "MINIXRS_PROOF=1", NULL };
	pid_t me = getpid();
	pid_t a, got;
	int status = 0;

	a = fork();
	if (a < 0) {
		say("minix.rs spawn: fork FAIL child=a errno=%d\n", errno);
		return EXIT_FORK_A;
	}
	if (a == 0) {
		/* The child. `me` is the parent's pid, copied with the rest of
		 * its memory. A getpid() that failed in the parent leaves a
		 * value no getppid() can equal, so this check holds both. */
		pid_t parent = getppid();

		if (me <= 0 || parent != me) {
			say("minix.rs spawn: ppid FAIL ppid=%d want=%d\n",
			    (int)parent, (int)me);
			_exit(CHILD_BAD_PPID);
		}
		execve(args_path, argv, envp);
		/* Only a refused exec comes back. */
		say("minix.rs spawn: exec FAIL errno=%d\n", errno);
		_exit(CHILD_EXEC_RETURNED);
	}

	errno = 0;
	got = waitpid(a, &status, 0);
	if (got != a || !WIFEXITED(status) ||
	    WEXITSTATUS(status) != PROOF_ARGC) {
		say("minix.rs spawn: exited FAIL rc=%d errno=%d status=0x%x\n",
		    (int)got, errno, (unsigned)status);
		return EXIT_WAIT_A;
	}
	say("minix.rs spawn: ppid ok\n");
	say("minix.rs spawn: exited status=%d\n", WEXITSTATUS(status));
	return 0;
}

/* Steps 2 and 3: child B spins, is polled, killed and reaped. Leaves B's pid
 * in *reaped for step 4, which asks PM about it. */
static int step_kill_and_wait(pid_t *reaped)
{
	pid_t b, got;
	int status = 0;
	int rc;

	b = fork();
	if (b < 0) {
		say("minix.rs spawn: fork FAIL child=b errno=%d\n", errno);
		return EXIT_FORK_B;
	}
	if (b == 0) {
		/* The child: runnable for ever, so that only a signal ends
		 * it. The counter is volatile so the loop is a real one. */
		volatile unsigned long spin = 0;

		for (;;)
			spin++;
	}

	errno = 0;
	got = waitpid(b, &status, WNOHANG);
	if (got != 0) {
		say("minix.rs spawn: wnohang FAIL rc=%d errno=%d status=0x%x\n",
		    (int)got, errno, (unsigned)status);
		/* B is still spinning. Stop it if that is possible; a B that
		 * outlives this program takes a CPU share until the boot
		 * ends, and nothing reaps it. */
		(void)kill(b, SIGKILL);
		return EXIT_WNOHANG;
	}
	say("minix.rs spawn: wnohang ok\n");

	errno = 0;
	rc = kill(b, SIGTERM);
	if (rc != 0) {
		/* Not waited for: B was not killed, and a wait for a child
		 * that spins for ever does not return. */
		say("minix.rs spawn: kill FAIL rc=%d errno=%d\n", rc, errno);
		return EXIT_KILL;
	}

	errno = 0;
	status = 0;
	got = waitpid(b, &status, 0);
	if (got != b || !WIFSIGNALED(status) || WTERMSIG(status) != SIGTERM) {
		say("minix.rs spawn: killed FAIL rc=%d errno=%d status=0x%x\n",
		    (int)got, errno, (unsigned)status);
		return EXIT_WAIT_B;
	}
	say("minix.rs spawn: killed sig=%d\n", WTERMSIG(status));
	*reaped = b;
	return 0;
}

/* One denial: `rc` must be -1 and errno `want`. Returns 1 when it was, and
 * prints the probe's FAIL line when it was not. Call it with errno as the
 * probe left it. */
static int denied(const char *name, long rc, int want)
{
	int err = errno;

	if (rc == -1 && err == want)
		return 1;
	say("minix.rs spawn: denials FAIL %s rc=%ld errno=%d\n", name, rc, err);
	return 0;
}

/* Step 4: the five refusals. `reaped` is B's pid, reaped by step 3. Nothing
 * has forked since, though PM would not have given a fork that pid if it had. */
static int step_denials(pid_t reaped)
{
	static char *const argv[] = { "args", NULL };
	static char *const envp[] = { NULL };
	char *big_argv[3];
	int status = 0;
	int n = 0;

	/* The reaped pid first of the five. No later fork is given it -- PM's
	 * pid counter does not step back -- so its place in the order is free. */
	errno = 0;
	n += denied("kill-reaped", kill(reaped, 0), ESRCH);

	errno = 0;
	n += denied("kill-init", kill(1, SIGTERM), EPERM);

	errno = 0;
	n += denied("wait-stranger", waitpid(1, &status, 0), ECHILD);

	errno = 0;
	n += denied("exec-relative", execve(args_relative, argv, envp), ENOENT);

	/* An argument longer than a whole block. Refused before anything of
	 * this process is replaced -- which the lines below, printed by this
	 * same image, are the proof of. */
	memset(big_arg, 'x', BIG_ARG_LEN);
	big_arg[BIG_ARG_LEN] = '\0';
	big_argv[0] = "args";
	big_argv[1] = big_arg;
	big_argv[2] = NULL;
	errno = 0;
	n += denied("exec-too-big", execve(args_path, big_argv, envp), E2BIG);

	if (n != DENIAL_PROBES)
		return EXIT_DENIALS;
	say("minix.rs spawn: denials ok n=%d\n", n);
	return 0;
}

int main(void)
{
	pid_t reaped = 0;
	int rc;

	rc = step_exec_and_wait();
	if (rc == 0)
		rc = step_kill_and_wait(&reaped);
	/* Directly after the reap of B. Nothing forks in between, and nothing
	 * depends on that. */
	if (rc == 0)
		rc = step_denials(reaped);

	if (rc != 0)
		return rc;
	return output_failed ? EXIT_OUTPUT : 0;
}
