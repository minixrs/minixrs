/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors */
/*
 * minix.rs `args` -- the second translation unit (pre-Phase-7 chunk 7).
 *
 * Everything main.c calls is defined here, so the program links only if both
 * objects reached the link, and its second line is right only if both were
 * compiled from the sources in this directory: the table is here and the
 * multiplier is in main.c. See main.c for the program.
 */

#include <stddef.h>
#include <stdio.h>

#include "print.h"

/*
 * The table main.c never sees. Its sum is 50; main.c multiplies by 7, and
 * `sum=350` in tests/qemu-boot.expected is what pins the pair. Change an entry
 * here and that marker goes MISSING -- the mutation that proves the line comes
 * from this file as well as main.c.
 */
static const long table[] = { 3, 5, 8, 13, 21 };

void args_print(int argc, char **argv, char **envp)
{
	int i;

	printf("minix.rs args: argc=%d", argc);
	for (i = 0; i < argc; i++)
		printf(" argv[%d]=%s", i, argv[i]);
	/* The environment is a NULL-terminated vector with no count of its
	 * own: the kernel's frame ends it with the NULL this loop stops at,
	 * and an exec without an environment leaves that NULL first. */
	for (i = 0; envp != NULL && envp[i] != NULL; i++)
		printf(" env[%d]=%s", i, envp[i]);
	printf("\n");
}

long args_weighted_sum(long multiplier)
{
	long sum = 0;
	size_t i;

	for (i = 0; i < sizeof table / sizeof table[0]; i++)
		sum += table[i] * multiplier;
	return sum;
}
