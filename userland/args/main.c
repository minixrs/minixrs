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
 * Two lines, both on stdout:
 *
 *   minix.rs args: argc=1 argv[0]=args
 *   minix.rs args: two-file ok sum=350
 *
 * The first is the argument vector the kernel's exec built, read by ordinary
 * C through main's own parameters and printed by a function in print.c: one
 * argument today, the program's name. (Arguments to exec are pre-Phase-7 chunk
 * 8's, and this program is its ready target.)
 *
 * The second is a number neither file holds: print.c has a table, this file
 * has the multiplier. There is deliberately NO check of it here -- a
 * comparison against the expected sum would put the table's content in this
 * file too -- so the line always says `ok`, and it is the marker in
 * tests/qemu-boot.expected, which asserts the whole number, that fails when
 * either half changes.
 *
 * Both lines leave in ONE write, at the fflush that ends main: stdout is made
 * fully buffered first. The reason is in main.
 *
 * No line here says FAIL. The one thing that can go wrong without the kernel
 * or the battery saying so is the output not reaching the console, and that is
 * the exit status: 0 only when the flush succeeded, so anything else is the
 * battery's `rotation FAIL ... status=0x100`.
 */

#include <stdio.h>

#include "print.h"

/* What print.c's table is multiplied by. 50 x 7 = 350. */
#define MULTIPLIER 7

int main(int argc, char **argv)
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

	args_print(argc, argv);
	printf("minix.rs args: two-file ok sum=%ld\n",
	       args_weighted_sum(MULTIPLIER));

	/* Flushed here rather than left to exit(), so that a write that failed
	 * is this program's exit status and not two lines that silently never
	 * came. One write: everything buffered, and nothing beside it. */
	if (fflush(stdout) != 0)
		return 1;
	return 0;
}
