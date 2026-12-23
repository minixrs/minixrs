/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors */
/*
 * minix.rs `args` -- a C program of two source files that prints its argument
 * vector (pre-Phase-7 chunk 7, spec U9).
 *
 * It is here for the build, not for the libc: `hello` and `fileio` are one
 * file each, and until this chunk kernel/build.rs could build nothing else.
 * `args` is main.c, print.c and print.h, so every boot proves that a
 * directory of sources compiles, links and runs -- in both toolchain flavours,
 * an object per source and one link in the in-tree musl one, one driver call
 * in the SDK one. Exec'd by the proof battery (userland/battery) out of the
 * filesystem (/bin/args), exactly as hello is, once per round of its rotation.
 *
 * Two lines, both on stdout. As the battery's rotation execs it -- no argument
 * block, so the kernel builds the one-argument frame and an empty
 * environment -- they are:
 *
 *   minix.rs args: argc=1 argv[0]=args
 *   minix.rs args: two-file ok sum=350
 *
 * The first is the whole of what the kernel's exec built, read by ordinary C
 * through main's own three parameters and printed by a function in print.c:
 * EVERY argument, then EVERY environment string, on the one line. Since
 * pre-Phase-7 chunk 8 an exec can carry arguments and an environment, and
 * this program is the target `spawn` (userland/spawn) proves that with:
 * execve("/bin/args", {"args", "one", "two", "three"}, {"MINIXRS_PROOF=1"})
 * prints
 *
 *   minix.rs args: argc=4 argv[0]=args argv[1]=one argv[2]=two argv[3]=three env[0]=MINIXRS_PROOF=1
 *
 * With no environment nothing follows the last argument, which is what keeps
 * the rotation's line byte for byte what it was before the program grew.
 *
 * The second is a number neither file holds: print.c has a table, this file
 * has the multiplier. There is deliberately NO check of it here -- a
 * comparison against the expected sum would put the table's content in this
 * file too -- so the line always says `ok`, and it is the marker in
 * tests/qemu-boot.expected, which asserts the whole number, that fails when
 * either half changes.
 *
 * Both lines leave in ONE write, at the fflush that ends main: stdout is made
 * fully buffered first. The reason is in main. (One write as long as the two
 * lines fit stdio's buffer, BUFSIZ, 1024 bytes: every exec the boot makes of
 * this program is far inside it. An argument block near the exec limit, 4096
 * bytes, would leave in several.)
 *
 * No line here says FAIL. The one thing that can go wrong without the kernel
 * or whoever exec'd it saying so is the output not reaching the console, and
 * that is the exit status:
 *
 *   0        argc == 1 and the flush succeeded -- the rotation's exec, and the
 *            status the battery checks it for;
 *   argc     argc > 1 and the flush succeeded: the count itself, so the
 *            parent that passed the arguments can read back how many arrived
 *            (`spawn` expects 4). Capped at EXIT_ARGC_MAX, since an exit
 *            status keeps eight bits;
 *   1        setvbuf or the flush failed -- the battery's `rotation FAIL ...
 *            status=0x100`. It cannot be taken for a count: a count is only
 *            reported when it is 2 or more.
 */

#include <stdio.h>

#include "print.h"

/* What print.c's table is multiplied by. 50 x 7 = 350. */
#define MULTIPLIER 7

/* The largest argument count the exit status reports as itself: the status
 * PM keeps is one byte, so 256 arguments would exit 0 and 257 would exit 1 --
 * the two statuses that mean something else here. */
#define EXIT_ARGC_MAX 255

int main(int argc, char **argv, char **envp)
{
	/*
	 * Fully buffered from the first byte, so that a line is never sent in
	 * pieces. Left alone, musl's stdout starts LINE buffered (hello.c has
	 * the detail), and a line printf assembles from several conversions
	 * then leaves as two iovecs -- what was buffered so far, and the piece
	 * that holds the newline. The fork's writev is one VFS_WRITE per iovec,
	 * and four other processes are writing to the same console: on this
	 * program's first boots, before this call was here, another process's
	 * line or a kernel trace line stood between `argv[0]=args` and its
	 * newline in five runs of six. It must be the first operation on the
	 * stream, and it is.
	 */
	if (setvbuf(stdout, NULL, _IOFBF, 0) != 0)
		return 1;

	args_print(argc, argv, envp);
	printf("minix.rs args: two-file ok sum=%ld\n",
	       args_weighted_sum(MULTIPLIER));

	/* Flushed here rather than left to exit(), so that a write that failed
	 * is this program's exit status and not two lines that silently never
	 * came. One write: everything buffered, and nothing beside it. */
	if (fflush(stdout) != 0)
		return 1;

	/* The header comment has the three statuses. */
	if (argc <= 1)
		return 0;
	return argc > EXIT_ARGC_MAX ? EXIT_ARGC_MAX : argc;
}
