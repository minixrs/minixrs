/* SPDX-License-Identifier: BSD-3-Clause */
/* Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors */
/*
 * minix.rs `args` -- what print.c gives main.c (pre-Phase-7 chunk 7).
 *
 * The program's own header, found through the `-I userland/args` that
 * kernel/build.rs puts on every C program's compile line.
 */

#ifndef MINIXRS_ARGS_PRINT_H
#define MINIXRS_ARGS_PRINT_H

/* Print `minix.rs args: argc=<argc>`, ` argv[<i>]=<argv[i]>` for every
 * argument and ` env[<i>]=<envp[i]>` for every environment string, as one
 * line on stdout. `envp` is NULL-terminated, and may be NULL. */
void args_print(int argc, char **argv, char **envp);

/* The sum of print.c's table, each entry multiplied by `multiplier`. */
long args_weighted_sum(long multiplier);

#endif
