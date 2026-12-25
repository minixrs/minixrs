#!/usr/bin/env bash
#
# tools/derive-fail-markers.sh -- derive, from source, every boot-log `FAIL`
# line family that code can print and that no forbidden marker file covers
# (pre-Phase-7 chunk 4, spec M1).
#
#   usage: tools/derive-fail-markers.sh [--all] [--root <dir>]
#          tools/derive-fail-markers.sh --self-test
#
# A tool, not a gate: nothing in CI runs it. Its output is what to ADD BY HAND
# to tests/qemu-boot*.forbidden -- which file is a reading, not a derivation
# (spec M2): a family goes in the common file unless a healthy boot of one
# machine prints it (tests/qemu-boot.<gpu|ramfb>.forbidden).
#
# WHAT IT READS. Every `*.rs`, `*.c` and `*.h` file under `servers/*`,
# `drivers/*`, `fs/*`, `userland/*` and `kernel/src` that holds the bytes
# `FAIL`. Skipped: any `target/` or `tests/` directory and a crate's own
# `build.rs` (host code). A `*.S` / `*.s` file that holds `FAIL` is not parsed;
# it is reported under "could not derive" rather than passed over.
#
# WHAT A FAMILY IS. Each string literal of live code in which `FAIL` stands as a
# word is cut at its first format field (`{` in Rust, `%` in C) or escape (`\`,
# so a `\n` ends it) and right-trimmed: that is a VARIANT. It is prefixed the
# way its crate prints it (below), and its FAMILY is that text up to and
# including the word `FAIL` -- `[diag vfs] fs.deny FAIL` is one family with
# nine variants (`... FAIL setup mount`, `... FAIL too-long rc=`, ...). One
# forbidden line normally forbids a family, which is why families are what is
# reported; coverage is decided per variant.
#
#   * Comments (`//`, `///`, `//!`, `/* */`, nested in Rust) are not code.
#   * `FAIL` inside a longer word (`"KBD_FAIL"`, `"FAILED"`) is not the marker
#     word; such a literal is shown by --all as `ignored` and nowhere else. An
#     identifier outside a literal (`STATUS_FAILED`) is never looked at.
#   * Test code is not boot code: an item under `#[test]`, or under a `#[cfg(..)]`
#     that names `test` without `not`/`any`, is skipped whole, and `#![cfg(test)]`
#     skips the rest of its block or file. Code under any other `cfg` (a feature,
#     `not(test)`) counts: some build prints it.
#   * A literal split across `concat!` is joined when every part is a literal.
#   * Adjacent C string literals are joined.
#
# THE PREFIX. A server or driver has no console: it prints through
# server-rt's `diag_fmt` / `diag_print`, a SYS_DIAGCTL kernel call, and the
# KERNEL writes `[diag <name>] ` before the text (kernel/src/system/
# do_diagctl.rs), where <name> is the caller's `Proc::name` -- never anything
# the caller sent. So <name> is derived, not listed here, by the chain the build
# itself follows:
#
#   kernel/build.rs               (.., workspace.join("<crate dir>"), <slot>)
#   kernel-shared/src/com.rs      pub const X_PROC_NR: ProcNr = ProcNr::new(<slot>)
#   kernel/src/proc/table.rs      BootEntry { nr: X_PROC_NR, name: b"<name>", .. }
#
# which is how `drivers/virtio-blk` comes to speak as `[diag vblk]`. Per crate:
#
#   * it references `diag_fmt`/`diag_print` in a non-comment line and has a
#     boot slot             -> every literal is prefixed `[diag <name>] `;
#   * it is a library (Cargo.toml, src/lib.rs, no src/main.rs; `driver-rt`)
#                            -> every literal is attributed to EVERY crate here
#     whose Cargo.toml depends on it, with that crate's prefix. This is "linked
#     into", not "called by": `[diag tty] virtio FAIL` is derived although TTY
#     never calls `adopt`. Erring that way forbids a line nobody prints;
#     erring the other way would drop one somebody does;
#   * anything else (`userland/*`, the kernel) -> verbatim: the literal is the
#     line (`minix.rs init: ...`, `[fb] FAIL`).
#
# FRAGMENTS. A literal that cannot begin a line -- it starts with a blank, or
# with `FAIL` itself outside a direct `diag_fmt(format_args!(..))` /
# `diag_print(..)` -- is a piece of a line assembled elsewhere. Two shapes are
# followed; anything else is listed under "could not derive", never dropped:
#
#   * a format argument: the fragment is an argument of a call whose first
#     argument is a format string with exactly one field, `{}` or `%s`
#     (`printf("minix.rs hello: iov %s\n", ok ? "ok" : "FAIL")`);
#   * a line builder: the fragment is the last argument of a call that is a
#     top-level statement of a function, and the statements straight before it
#     each append a literal or one of the function's parameters as THEIR last
#     argument (`append(&mut line, n, marker)`, `put_str(name)`; a callee
#     defined in the same file that itself holds literals, like fileio's
#     `begin(name)`, is read through). The parameter is then resolved at every
#     live call of the function in the same file: a literal, a `const` holding
#     one, or a parameter of the caller (followed up, four levels at most).
#
# WHAT IT DOES NOT SEE: whether a literal is ever printed (a `const`, a
# `Display` arm and a dead function all count, as whole lines); a line whose
# `FAIL` comes out of a format field; a helper called from another file; a
# `mod tests;` kept in its own file outside `tests/`; a library's library; a
# library outside the trees walked (server-rt, minixrs-ipc, kernel-shared: no
# `FAIL` literal today); a `FAIL` spelled across the pieces of a `concat!`
# (`concat!("FA", "IL")` -- a piece that holds the whole word is seen).
#
# AND ONE THING IT DROPS: test code is skipped from its `#[cfg(test)]` to the
# end of the ITEM that follows, the next `;` or `{...}`. On anything that is
# not an item -- a struct field, a match arm, a parameter -- that reaches into
# the live code behind it, and a `FAIL` literal there is neither reported nor
# listed as underived. Every `#[cfg(test)]` in the trees walked sits on a
# `mod`, `fn`, `const` or `pub` item today (pre-Phase-7 chunk 4's review);
# keep it so, or teach the skip to stop at a depth-0 `,`.
#
# COVERED. A variant is covered when some marker line of some
# tests/qemu-boot*.forbidden file (blank and `#` lines skipped, as
# check-boot-log.sh skips them) is a substring of it: that marker fires on
# every line the variant can produce. Note this reads ALL the forbidden files,
# so a family forbidden on one machine only counts as covered by that
# machine's file alone; --all names the files. A variant no marker is a
# substring of, but which a marker CONTINUES (the marker starts with the
# variant's tail and goes on: `[diag x] y FAIL bad` against the variant
# `[diag x] y FAIL`), is only partially covered -- its other spellings are not
# forbidden.
#
# OUTPUT (stdout), default:
#
#   <file>:<line><TAB><prefixed family>        one per family NO variant of which
#                                              is covered; sorted by crate, then
#                                              family; <file>:<line> is its first
#                                              print site
#   # partially covered ...                    then <file>:<line><TAB><variant>
#                                              <TAB><uncovered | only: marker (file)>
#                                              for each variant not covered, of a
#                                              family some marker does reach
#   # could not derive ...                     then <file>:<line><TAB><why>
#
# and a one-line count on stderr. --all instead prints every variant at every
# site, in source order: <verdict><TAB><file>:<line><TAB><text>, the verdict
# being `covered:<files>`, `partial:<marker>`, `uncovered`, `underived` or
# `ignored`.
#
# EXIT: 0 when no variant is uncovered and nothing is underivable (a variant
# that is only partially covered is reported but does not fail); 1 otherwise;
# 64 on a usage error; 66 when --root is not a directory.
#
# Needs bash 3.2, POSIX awk/find/sort (no gawk), mktemp, and a grep with -m
# (GNU and BSD both). Without --root it reads the repository this script is in.

set -euo pipefail
export LC_ALL=C

USAGE="usage: $0 [--all] [--root <dir>]
       $0 --self-test"

# ---------------------------------------------------------------------------
# The lexer and the per-file analysis. One awk run per source file.
#   -v mode=rust|c   -v rel=<path to print>   -v diag=1 if the crate speaks
#   through diag_fmt/diag_print
# Prints  H <rel> <line> <variant>     a line head, unprefixed
#         U <rel> <line> <why>         a literal that could not be derived
#         X <rel> <line> <literal>     FAIL inside a longer word: ignored
# ---------------------------------------------------------------------------
# shellcheck disable=SC2016  # awk programs: nothing in them is for the shell
ANALYZE='
function add(k, t) {
    if (mode == "c" && k == "S" && nt > 0 && K[nt] == "S") { T[nt] = T[nt] t; return }
    nt++; K[nt] = k; T[nt] = t; LN[nt] = (k == "S") ? sline : NR
}
function begin_str(h) { st = "str"; sbuf = ""; sline = NR; rawh = h; cont = 0 }
function end_str() { st = "code"; add("S", sbuf) }
# Scan the string body starting at column p of `line`; return the next column.
function scan_str(p,   r, i, k, term, aft) {
    r = substr(line, p)
    if (rawh >= 0) {
        term = "\""
        for (k = 0; k < rawh; k++) term = term "#"
        i = index(r, term)
        if (i) { sbuf = sbuf substr(r, 1, i - 1); end_str(); return p + i - 1 + length(term) }
        sbuf = sbuf r; cont = 0
        return length(line) + 1
    }
    match(r, /^([^"\\]|\\.)*/)
    if (RLENGTH < 0) RLENGTH = 0
    sbuf = sbuf substr(r, 1, RLENGTH)
    aft = substr(r, RLENGTH + 1)
    if (substr(aft, 1, 1) == "\"") { k = RLENGTH; end_str(); return p + k + 1 }
    cont = (aft == "\\")
    return length(line) + 1
}
function scan_block(p,   r, i1, i2) {
    r = substr(line, p)
    i1 = index(r, "*/")
    i2 = (mode == "rust") ? index(r, "/*") : 0
    if (i2 && (!i1 || i2 < i1)) { bdepth++; return p + i2 + 1 }
    if (i1) { bdepth--; if (bdepth == 0) st = "code"; return p + i1 + 1 }
    return length(line) + 1
}
function P(i, s) { return K[i] == "P" && T[i] == s }
function ID(i, s) { return K[i] == "I" && T[i] == s }
function out(kind, ln, text) { printf "%s\t%s\t%d\t%s\n", kind, rel, ln, text }
function failword(s) { return s ~ /(^|[^A-Za-z0-9_])FAIL([^A-Za-z0-9_]|$)/ }
function cutlit(s,   i) {
    i = index(s, FIELD); if (i) s = substr(s, 1, i - 1)
    i = index(s, "\\"); if (i) s = substr(s, 1, i - 1)
    sub(/[ \t]+$/, "", s)
    return s
}
function kill(a, b,   x) { for (x = a; x <= b; x++) dead[x] = 1 }
function fn_of(i,   f, best, bb) {
    best = 0; bb = 0
    for (f = 1; f <= nf; f++)
        if (fb0[f] && fb0[f] < i && i < fb1[f] && fb0[f] > bb) { best = f; bb = fb0[f] }
    return best
}
function fn_named(name,   f) {
    for (f = 1; f <= nf; f++) if (fname[f] == name && fb0[f] && !dead[fdef[f]]) return f
    return 0
}
function param_of(f, name,   j) {
    for (j = 1; j <= fnp[f]; j++) if (fp[f, j] == name) return j
    return 0
}
function has_lit(f,   x) {
    for (x = fb0[f] + 1; x < fb1[f]; x++) if (K[x] == "S") return 1
    return 0
}
# First token of the statement that token x belongs to, in the block opened at b0.
function stmt_start(x, b0,   y, z) {
    y = x
    while (y - 1 > b0) {
        z = y - 1
        if (K[z] == "P" && encl[z] == b0 && (T[z] == ";" || T[z] == "}")) break
        y--
    }
    return y
}
# Is the statement s..e (e its `;`) one call whose LAST argument is a literal or
# a parameter?  Sets ei_kind ("L"/"I"), ei_tok (token index), ei_q (its `(`).
function emit_shape(s, e,   q, x, la) {
    if (e - 1 <= s || !P(e - 1, ")")) return 0
    q = mate[e - 1]
    if (!q || q <= s || K[q - 1] != "I") return 0
    for (x = s; x < q - 1; x++)
        if (K[x] == "S" || (K[x] == "P" && (T[x] == "(" || T[x] == "[" || T[x] == "{"))) return 0
    la = q + 1
    for (x = e - 2; x > q; x--) if (P(x, ",") && encl[x] == q) { la = x + 1; break }
    if (P(la, "&")) la++
    if (la != e - 2) return 0
    if (K[la] == "S") { if (index(T[la], FIELD) || index(T[la], "\\")) return 0; ei_kind = "L" }
    else if (K[la] == "I") ei_kind = "I"
    else return 0
    ei_tok = la; ei_q = q
    return 1
}
# Items of one statement of function f, in order, into sk[]/sv[] (1..sn).
# 0 when the statement appends nothing this script can follow.
function stmt_items(s, e, f,   g, argk, argv, b0, b1, x, y, seen, k, pj, q, tok) {
    sn = 0
    if (!emit_shape(s, e)) return 0
    q = ei_q; tok = ei_tok
    g = fn_named(T[q - 1])
    if (g && has_lit(g)) {
        # A callee that holds literals of its own: read through it, one
        # argument, one parameter.
        if (fnp[g] != 1 || tok != q + 1) return 0
        if (ei_kind == "L") { argk = "L"; argv = T[tok] }
        else { pj = param_of(f, T[tok]); if (!pj) return 0; argk = "P"; argv = pj }
        b0 = fb0[g]; b1 = fb1[g]; seen = 0
        x = b0 + 1
        while (x < b1) {
            y = x
            while (y < b1 && !(P(y, ";") && encl[y] == b0)) y++
            if (y >= b1) return 0
            if (emit_shape(x, y) && !(fn_named(T[ei_q - 1]) && has_lit(fn_named(T[ei_q - 1])))) {
                seen = 1
                if (ei_kind == "L") { sn++; sk[sn] = "L"; sv[sn] = T[ei_tok] }
                else if (T[ei_tok] == fp[g, 1]) { sn++; sk[sn] = argk; sv[sn] = argv }
                else return 0
            } else {
                if (seen) return 0
                for (k = x; k < y; k++) if (K[k] == "S" || P(k, "(")) return 0
            }
            x = y + 1
        }
        return sn > 0
    }
    if (ei_kind == "L") { sn = 1; sk[1] = "L"; sv[1] = T[tok]; return 1 }
    pj = param_of(f, T[tok])
    if (!pj) return 0
    sn = 1; sk[1] = "P"; sv[1] = pj
    return 1
}
# Every value parameter k of function f takes at a live call in this file.
function resolve(f, k, lvl, ln0,   i, n, q, e, off, x, a, b, idx, found, g, pj, name) {
    name = fname[f]
    if (lvl > 4) { out("U", ln0, "more than four levels of callers above " name "()"); return }
    n = 0
    for (i = 2; i < nt; i++) {
        if (K[i] != "I" || T[i] != name || !P(i + 1, "(") || !mate[i + 1] || dead[i]) continue
        if (i == fdef[f] || ID(i - 1, "fn")) continue
        if (mode == "c" && cdep[i] == 0) continue
        n++
        q = i + 1; e = mate[q]
        off = (P(i - 1, ".") && fp[f, 1] == "self") ? 1 : 0
        idx = 1; a = q + 1; found = 0
        for (x = q + 1; x <= e; x++) {
            if (x == e || (P(x, ",") && encl[x] == q)) {
                if (idx == k - off) { b = x - 1; found = 1; break }
                idx++; a = x + 1
            }
        }
        if (found && P(a, "&")) a++
        if (found && a == b && K[a] == "S") { mk_n++; mk_t[mk_n] = T[a]; mk_l[mk_n] = LN[a]; continue }
        if (found && a == b && K[a] == "I") {
            if (T[a] in cval) { mk_n++; mk_t[mk_n] = cval[T[a]]; mk_l[mk_n] = LN[a]; continue }
            g = fn_of(i)
            pj = g ? param_of(g, T[a]) : 0
            if (pj) { resolve(g, pj, lvl + 1, LN[i]); continue }
        }
        out("U", LN[i], "argument " k " of " name "() is not a literal, a const or a parameter")
    }
    if (n == 0) out("U", ln0, "no live call of " name "() in this file")
}
# Shape 1: the fragment is an argument beside a one-field format string.
function try_fmtarg(v, lo, ln,   p, fmt, fld, i, pre, cnt, s) {
    for (p = encl[lo]; p; p = encl[p]) {
        if (P(p, "{")) return 0
        if (P(p, "(") && K[p + 1] == "S" && p + 1 != lo) break
    }
    if (!p) return 0
    fmt = T[p + 1]
    fld = (mode == "c") ? "%s" : "{}"
    i = index(fmt, fld)
    if (!i) return 0
    cnt = 0; s = fmt
    while (index(s, FIELD)) { cnt++; s = substr(s, index(s, FIELD) + 1) }
    if (cnt != 1) return 0
    pre = substr(fmt, 1, i - 1)
    if (index(pre, "\\")) return 0
    v = pre v
    if (v ~ /^[ \t]/ || v ~ /^FAIL/) return 0
    out("H", ln, v)
    return 1
}
# Shape 2: the fragment is appended by a line builder.
function try_builder(v, lo, hi, ln,   p, f, b0, s, e, n, j, np, pidx, pre, mid, m, rk, rv, rn) {
    if (!P(hi + 1, ")")) return 0
    p = mate[hi + 1]
    if (!p || !(P(lo - 1, ",") || lo - 1 == p)) return 0
    f = fn_of(p)
    if (!f) return 0
    b0 = fb0[f]
    if (encl[p] != b0) return 0
    # Walk the statements before this one, nearest first; rk/rv hold the items
    # in REVERSE order.
    rn = 0
    e = stmt_start(p, b0) - 1
    while (e > b0 && P(e, ";") && encl[e] == b0) {
        s = stmt_start(e, b0)
        if (!stmt_items(s, e, f)) break
        for (j = sn; j >= 1; j--) { rn++; rk[rn] = sk[j]; rv[rn] = sv[j] }
        e = s - 1
    }
    if (rn == 0 || rk[rn] != "L" || rv[rn] ~ /^[ \t]/) return 0
    np = 0; pre = ""; mid = ""
    for (j = rn; j >= 1; j--) {
        if (rk[j] == "P") { np++; pidx = rv[j] }
        else if (np == 0) pre = pre rv[j]
        else mid = mid rv[j]
    }
    if (np > 1) return 0
    if (np == 0) { out("H", ln, pre v); return 1 }
    mk_n = 0
    resolve(f, pidx, 0, ln)
    for (m = 1; m <= mk_n; m++) {
        if (index(mk_t[m], FIELD) || index(mk_t[m], "\\"))
            out("U", mk_l[m], "the name handed to " fname[f] "() holds a format field or an escape")
        else out("H", mk_l[m], pre mk_t[m] mid v)
    }
    return 1
}
function literal(text, lo, hi, ln,   v, direct) {
    v = cutlit(text)
    if (!failword(v)) { out("U", ln, "FAIL follows a format field or an escape: \"" text "\""); return }
    direct = P(lo - 1, "(") && (ID(lo - 2, "diag_print") || (P(lo - 2, "!") && ID(lo - 3, "format_args") && P(lo - 4, "(") && ID(lo - 5, "diag_fmt")))
    if (v !~ /^[ \t]/ && (v !~ /^FAIL/ || (diag && direct))) { out("H", ln, v); return }
    if (try_fmtarg(v, lo, ln)) return
    if (try_builder(v, lo, hi, ln)) return
    out("U", ln, "a fragment of a line assembled elsewhere: \"" text "\"")
}

BEGIN {
    Q = "\047"
    CHARRE = "^" Q "(\\\\.[^" Q "]*|[^" Q "\\\\])" Q
    FIELD = (mode == "c") ? "%" : "{"
    st = "code"; nt = 0; nf = 0
}
{
    line = $0
    sub(/\r$/, "", line)
    len = length(line)
    pos = 1
    if (st == "str") {
        if (cont) { rest = line; sub(/^[ \t]+/, "", rest); pos = len - length(rest) + 1 }
        else sbuf = sbuf "\\n"
        pos = scan_str(pos)
    }
    while (pos <= len) {
        if (st == "block") { pos = scan_block(pos); continue }
        rest = substr(line, pos)
        c = substr(rest, 1, 1)
        if (c == " " || c == "\t") { match(rest, /^[ \t]+/); pos += RLENGTH; continue }
        two = substr(rest, 1, 2)
        if (two == "//") break
        if (two == "/*") { st = "block"; bdepth = 1; pos += 2; continue }
        if (match(rest, /^[A-Za-z_][A-Za-z0-9_]*/)) {
            idlen = RLENGTH
            id = substr(rest, 1, idlen)
            aft = substr(rest, idlen + 1)
            if (mode == "rust" && id ~ /^(b|r|br|rb|c|cr)$/) {
                if (substr(aft, 1, 1) == "\"") {
                    pos += idlen + 1; begin_str((id ~ /r/) ? 0 : -1); pos = scan_str(pos); continue
                }
                if (id ~ /r/ && match(aft, /^#+"/)) {
                    pos += idlen + RLENGTH; begin_str(RLENGTH - 1); pos = scan_str(pos); continue
                }
                if (id == "b" && substr(aft, 1, 1) == Q) { pos += 1; continue }
            }
            add("I", id); pos += idlen; continue
        }
        if (match(rest, /^[0-9][A-Za-z0-9_]*/)) { add("N", substr(rest, 1, RLENGTH)); pos += RLENGTH; continue }
        if (c == "\"") { pos++; begin_str(-1); pos = scan_str(pos); continue }
        if (c == Q) {
            if (match(rest, CHARRE)) { add("N", Q); pos += RLENGTH } else pos++
            continue
        }
        if (two == "->" || two == "::" || two == "=>") { add("P", two); pos += 2; continue }
        add("P", c); pos++
    }
}
END {
    # Brackets: mate[], the innermost open bracket around each token, and the
    # curly depth.
    sp = 0; cd = 0
    for (i = 1; i <= nt; i++) {
        encl[i] = (sp > 0) ? stk[sp] : 0
        cdep[i] = cd
        if (K[i] != "P") continue
        t = T[i]
        if (t == "(" || t == "[" || t == "{") { stk[++sp] = i; if (t == "{") cd++ }
        else if (t == ")" || t == "]" || t == "}") {
            if (sp > 0) { mate[stk[sp]] = i; mate[i] = stk[sp]; sp--; encl[i] = (sp > 0) ? stk[sp] : 0 }
            if (t == "}" && cd > 0) { cd--; cdep[i] = cd }
        }
    }

    # Test-only code (Rust).
    if (mode == "rust") for (i = 1; i < nt; i++) {
        if (!P(i, "#")) continue
        j0 = i + 1; inner = 0
        if (P(j0, "!")) { inner = 1; j0++ }
        if (!P(j0, "[") || !mate[j0]) continue
        j1 = mate[j0]
        hastest = 0; neg = 0
        for (x = j0 + 1; x < j1; x++) if (K[x] == "I") {
            if (T[x] == "test") hastest = 1
            if (T[x] == "not" || T[x] == "any") neg = 1
        }
        if (!((ID(j0 + 1, "test") && j1 == j0 + 2) || (ID(j0 + 1, "cfg") && hastest && !neg))) continue
        if (inner) { x = encl[i] ? mate[encl[i]] : nt; if (!x) x = nt; kill(i, x); continue }
        x = j1 + 1
        while (P(x, "#") && P(x + 1, "[") && mate[x + 1]) x = mate[x + 1] + 1
        for (; x <= nt; x++) {
            if (K[x] != "P") continue
            if (T[x] == ";") break
            if (T[x] == "{") { x = mate[x] ? mate[x] : nt; break }
            if ((T[x] == "(" || T[x] == "[") && mate[x]) x = mate[x]
        }
        kill(i, x)
    }

    # Function definitions: name, parameter names, body.
    for (i = 1; i < nt; i++) {
        if (mode == "rust") {
            if (!(ID(i, "fn") && K[i + 1] == "I")) continue
            namei = i + 1; k = i + 2
            if (P(k, "<")) {
                d = 0
                for (; k <= nt; k++) {
                    if (P(k, "<")) d++
                    else if (P(k, ">")) { d--; if (d == 0) { k++; break } }
                }
            }
        } else {
            if (!(K[i] == "I" && cdep[i] == 0 && encl[i] == 0 && P(i + 1, "(") && mate[i + 1] && P(mate[i + 1] + 1, "{"))) continue
            if (T[i] ~ /^(if|while|for|switch)$/) continue
            namei = i; k = i + 1
        }
        if (!P(k, "(") || !mate[k]) continue
        f = ++nf; fname[f] = T[namei]; fdef[f] = namei
        e = mate[k]; np = 0; ps = k + 1; d = 0
        for (x = k + 1; x <= e; x++) {
            if (x == e || (P(x, ",") && encl[x] == k && d == 0)) {
                if (x > ps) {
                    pn = ""
                    if (mode == "rust") {
                        for (y = ps; y < x; y++) {
                            if (P(y, ":")) break
                            if (K[y] == "I" && T[y] != "mut" && T[y] != "ref") { pn = T[y]; break }
                        }
                    } else {
                        for (y = ps; y < x; y++) if (K[y] == "I") pn = T[y]
                    }
                    np++; fp[f, np] = pn
                }
                ps = x + 1
            } else if (P(x, "<")) d++
            else if (P(x, ">") && d > 0) d--
        }
        fnp[f] = np
        for (x = e + 1; x <= nt; x++) {
            if (P(x, ";")) break
            if (P(x, "{")) { if (mate[x]) { fb0[f] = x; fb1[f] = mate[x] } break }
            if ((P(x, "(") || P(x, "[")) && mate[x]) x = mate[x]
        }
    }

    # `const NAME: .. = "literal";`
    if (mode == "rust") for (i = 1; i < nt; i++) {
        if (!(ID(i, "const") || ID(i, "static")) || dead[i]) continue
        n = i + 1
        if (ID(n, "mut")) n++
        if (K[n] != "I") continue
        for (x = n + 1; x <= n + 14 && x < nt; x++) {
            if (P(x, ";")) break
            if (P(x, "=")) { if (K[x + 1] == "S" && P(x + 2, ";")) cval[T[n]] = T[x + 1]; break }
        }
    }

    for (i = 1; i <= nt; i++) {
        if (K[i] != "S" || dead[i] || index(T[i], "FAIL") == 0) continue
        p = encl[i]
        if (mode == "rust" && p && P(p, "(") && P(p - 1, "!") && ID(p - 2, "concat") && mate[p]) {
            if (cdone[p]) continue
            cdone[p] = 1
            ok = 1; text = ""
            for (x = p + 1; x < mate[p]; x++) {
                if (K[x] == "S") text = text T[x]
                else if (!P(x, ",")) ok = 0
            }
            if (!ok) { out("U", LN[i], "concat! with a part that is not a string literal: \"" T[i] "\""); continue }
            if (!failword(text)) { out("X", LN[i], text); continue }
            literal(text, p - 2, mate[p], LN[i])
            continue
        }
        if (!failword(T[i])) { out("X", LN[i], T[i]); continue }
        literal(T[i], i, i, LN[i])
    }
}
'

# ---------------------------------------------------------------------------
# <crate dir> TAB <name the kernel prints>, by the three-file chain above.
# ---------------------------------------------------------------------------
# shellcheck disable=SC2016
SLOTS='
FNR == 1 { fileno++ }
{ sub(/\/\/.*/, "") }
fileno == 1 { buf = buf " " $0 }
fileno == 2 && match($0, /const [A-Z0-9_]+: ProcNr = ProcNr::new\([0-9]+\)/) {
    s = substr($0, RSTART, RLENGTH)
    name = s; sub(/^const /, "", name); sub(/:.*/, "", name)
    num = s; sub(/.*new\(/, "", num); sub(/\)/, "", num)
    cn[num] = cn[num] " " name
}
fileno == 3 {
    if (match($0, /nr: [A-Z0-9_]+/)) cur = substr($0, RSTART + 4, RLENGTH - 4)
    if (match($0, /name: b"[^"]*"/)) {
        if (cur != "") tn[cur] = substr($0, RSTART + 8, RLENGTH - 9)
        cur = ""
    }
}
END {
    while (match(buf, /workspace\.join\("[^"]+"\),[ \t]*-?[0-9]+/)) {
        s = substr(buf, RSTART, RLENGTH)
        buf = substr(buf, RSTART + RLENGTH)
        dir = s; sub(/^workspace\.join\("/, "", dir); sub(/".*/, "", dir)
        num = s; sub(/.*,[ \t]*/, "", num)
        k = split(cn[num], cs, " ")
        for (j = 1; j <= k; j++) if (cs[j] in tn) print dir "\t" tn[cs[j]]
    }
}
'

# ---------------------------------------------------------------------------
# The verdict. Input: pass=1 the marker lines (<file> TAB <marker>), pass=2 the
# records  V|U|X TAB <crate> TAB <file> TAB <line> TAB <text>, sorted.
# ---------------------------------------------------------------------------
# shellcheck disable=SC2016
VERDICT='
function family(s,   t, off, at, pc, nc) {
    off = 0; t = s
    while (match(t, /FAIL/)) {
        at = off + RSTART
        pc = (at > 1) ? substr(s, at - 1, 1) : ""
        nc = substr(s, at + 4, 1)
        if (pc !~ /[A-Za-z0-9_]/ && nc !~ /[A-Za-z0-9_]/) return substr(s, 1, at + 3)
        off = at + 3; t = substr(s, off + 1)
    }
    return s
}
function isort(arr, n,   i, j, t) {
    for (i = 2; i <= n; i++) {
        t = arr[i]
        for (j = i - 1; j >= 1 && arr[j] > t; j--) arr[j + 1] = arr[j]
        arr[j + 1] = t
    }
}
BEGIN { FS = "\t" }
pass == 1 { nm++; mf[nm] = $1; mt[nm] = substr($0, length($1) + 2); next }
{
    kind = $1; crate = $2; site = $3 ":" $4
    text = $0; sub(/^[^\t]*\t[^\t]*\t[^\t]*\t[^\t]*\t/, "", text)
    if (kind == "U") { nd++; if (all) print "underived\t" site "\t" text; else ud[nd] = site "\t" text; next }
    if (kind == "X") { if (all) print "ignored\t" site "\t" text; next }
    # A variant: which markers fire on every line it can produce?
    cov = ""
    for (j = 1; j <= nm; j++) if (index(text, mt[j]) && index("," cov ",", "," mf[j] ",") == 0) cov = cov (cov == "" ? "" : ",") mf[j]
    part = ""
    if (cov == "") {
        for (j = 1; j <= nm && part == ""; j++) {
            m = mt[j]
            for (k = 1; k <= length(text); k++) {
                suf = substr(text, k)
                if (index(suf, "FAIL") == 0) break
                if (length(m) > length(suf) && substr(m, 1, length(suf)) == suf) { part = m " (" mf[j] ")"; break }
            }
        }
    }
    if (cov != "") v = "C"; else if (part != "") v = "P"; else v = "U"
    if (all) {
        if (v == "C") print "covered:" cov "\t" site "\t" text
        else if (v == "P") print "partial:" part "\t" site "\t" text
        else print "uncovered\t" site "\t" text
    }
    if (v == "U") nuv++
    fam = family(text); key = crate "\t" fam
    if (!(key in fseen)) { fseen[key] = 1; nfam++; fkey[nfam] = key; fsite[key] = site }
    fcnt[key, v]++
    vk = key "\t" text
    if (!(vk in vseen)) { vseen[vk] = 1; nv++; vkey[nv] = key; vtext[nv] = text; vsite[nv] = site; vverd[nv] = v; vpart[nv] = part }
}
END {
    nu = 0; np = 0
    for (i = 1; i <= nfam; i++) {
        key = fkey[i]
        if (fcnt[key, "C"] + fcnt[key, "P"] == 0) { nu++; ul[nu] = key "\t" fsite[key] }
    }
    for (i = 1; i <= nv; i++) {
        key = vkey[i]
        if (vverd[i] == "C" || fcnt[key, "C"] + fcnt[key, "P"] == 0) continue
        np++
        pl[np] = key "\t" vtext[i] "\t" vsite[i] "\t" (vverd[i] == "U" ? "uncovered" : "only: " vpart[i])
    }
    if (!all) {
        isort(ul, nu)
        for (i = 1; i <= nu; i++) { split(ul[i], a, "\t"); print a[3] "\t" a[2] }
        if (np > 0) {
            print "# partially covered -- a marker reaches the family, but not the variant shown"
            isort(pl, np)
            for (i = 1; i <= np; i++) { split(pl[i], a, "\t"); print a[4] "\t" a[3] "\t" a[5] }
        }
        if (nd > 0) {
            print "# could not derive -- read the source"
            for (i = 1; i <= nd; i++) print ud[i]
        }
    }
    printf "derive-fail-markers: %d families (%d variants): %d families uncovered, %d variants partially covered or uncovered beside a covered one, %d not derived\n", nfam, nv, nu, np, nd > "/dev/stderr"
    exit (nuv > 0 || nd > 0) ? 1 : 0
}
'

# Print the crates under ROOT, one per line: servers/pm ... and `kernel`.
list_crates() {
    local top d
    for top in servers drivers fs userland; do
        [[ -d "$ROOT/$top" ]] || continue
        for d in "$ROOT/$top"/*/; do
            [[ -d "$d" ]] || continue
            d="${d%/}"
            echo "$top/${d##*/}"
        done
    done
    if [[ -d "$ROOT/kernel/src" ]]; then echo kernel; fi
}

# Where a crate's sources are.
crate_src() { # <crate>
    if [[ "$1" == kernel ]]; then echo "$ROOT/kernel/src"; else echo "$ROOT/$1"; fi
}

# A crate's source files, host-only ones left out.
crate_files() { # <crate>
    local dir
    dir="$(crate_src "$1")"
    find "$dir" \( -type d \( -name target -o -name tests \) -prune \) -o \
        -type f \( -name '*.rs' -o -name '*.c' -o -name '*.h' -o -name '*.S' -o -name '*.s' \) -print |
        { grep -v -x -F -- "$dir/build.rs" || true; } | sort
}

# Does the crate name diag_fmt/diag_print outside a `//` comment?
uses_diag() { # <crate>
    local f
    while IFS= read -r f; do
        case "$f" in *.rs) ;; *) continue ;; esac
        if grep -qE '^([^/]|/[^/])*diag_(fmt|print)' -- "$f"; then return 0; fi
    done < <(crate_files "$1")
    return 1
}

is_library() { # <crate>
    local dir="$ROOT/$1"
    [[ "$1" != kernel && -f "$dir/Cargo.toml" && -f "$dir/src/lib.rs" && ! -f "$dir/src/main.rs" ]]
}

package_name() { # <Cargo.toml>
    awk '/^\[package\]/ { p = 1; next } /^\[/ { p = 0 }
         p && /^name[ \t]*=/ { sub(/^[^"]*"/, ""); sub(/".*/, ""); print; exit }' "$1"
}

run() {
    local work="$1" crate name pkg other okind oprefix f rel mode diag
    local slots="$work/slots" crates="$work/crates" recs="$work/records" marks="$work/markers"

    : >"$slots"
    if [[ -f "$ROOT/kernel/build.rs" && -f "$ROOT/kernel-shared/src/com.rs" && -f "$ROOT/kernel/src/proc/table.rs" ]]; then
        awk "$SLOTS" "$ROOT/kernel/build.rs" "$ROOT/kernel-shared/src/com.rs" \
            "$ROOT/kernel/src/proc/table.rs" >"$slots"
    fi

    # Pass 1: every crate that is not a library. <crate> TAB <kind> TAB <prefix>
    : >"$crates"
    : >"$work/libs"
    while IFS= read -r crate; do
        name="$(awk -F'\t' -v d="$crate" '$1 == d { print $2; exit }' "$slots")"
        diag=0
        if [[ "$crate" != kernel ]] && uses_diag "$crate"; then diag=1; fi
        if [[ "$diag" -eq 1 && -n "$name" ]]; then
            printf '%s\tdiag\t[diag %s] \n' "$crate" "$name" >>"$crates"
        elif is_library "$crate"; then
            printf '%s\t%s\n' "$crate" "$diag" >>"$work/libs"
        elif [[ "$diag" -eq 1 ]]; then
            printf '%s\tunknown\t\n' "$crate" >>"$crates"
        else
            printf '%s\tverbatim\t\n' "$crate" >>"$crates"
        fi
    done < <(list_crates)

    # Pass 2: a library speaks as each crate that depends on it.
    : >"$work/libprefix"
    while IFS=$'\t' read -r crate diag; do
        pkg="$(package_name "$ROOT/$crate/Cargo.toml")"
        while IFS=$'\t' read -r other okind oprefix; do
            [[ -f "$ROOT/$other/Cargo.toml" ]] || continue
            if [[ -n "$pkg" ]] && grep -qE "^${pkg}([ .=]|\$)" -- "$ROOT/$other/Cargo.toml"; then
                printf '%s\t%s\t%s\n' "$crate" "$okind" "$oprefix" >>"$work/libprefix"
            fi
        done <"$crates"
    done <"$work/libs"

    # The literals.
    : >"$recs"
    while IFS= read -r crate; do
        diag=0
        if grep -q "^$crate"$'\t'"diag"$'\t' "$crates" || grep -q "^$crate"$'\t'"1\$" "$work/libs"; then diag=1; fi
        while IFS= read -r f; do
            grep -q FAIL -- "$f" || continue
            rel="${f#"$ROOT"/}"
            case "$f" in
                *.rs) mode=rust ;;
                *.c | *.h) mode=c ;;
                *)
                    printf 'U\t%s\t%s\t%s\t%s\n' "$crate" "$rel" \
                        "$(grep -n -m1 FAIL -- "$f" | cut -d: -f1)" \
                        "assembly source holds FAIL and is not parsed" >>"$recs"
                    continue
                    ;;
            esac
            awk -v mode="$mode" -v rel="$rel" -v diag="$diag" "$ANALYZE" "$f" |
                awk -F'\t' -v crate="$crate" -v crates="$crates" -v libp="$work/libprefix" '
                    BEGIN {
                        while ((getline l < crates) > 0) { split(l, a, "\t"); if (a[1] == crate) { kind = a[2]; n = 1; pk[1] = a[2]; pp[1] = a[3] } }
                        while ((getline l < libp) > 0) { split(l, a, "\t"); if (a[1] == crate) { kind = "lib"; n++; pk[n] = a[2]; pp[n] = a[3] } }
                    }
                    {
                        text = $0; sub(/^[^\t]*\t[^\t]*\t[^\t]*\t/, "", text)
                        if ($1 != "H") { print $1 "\t" crate "\t" $2 "\t" $3 "\t" text; next }
                        if (n == 0) { print "U\t" crate "\t" $2 "\t" $3 "\ta library no crate here depends on: \"" text "\""; next }
                        for (i = 1; i <= n; i++) {
                            if (pk[i] == "unknown") print "U\t" crate "\t" $2 "\t" $3 "\tprinted through diag by a crate with no boot slot in kernel/build.rs: \"" text "\""
                            else print "V\t" crate "\t" $2 "\t" $3 "\t" pp[i] text
                        }
                    }' >>"$recs"
        done < <(crate_files "$crate")
    done < <(list_crates)

    # The markers.
    : >"$marks"
    for f in "$ROOT"/tests/qemu-boot*.forbidden; do
        [[ -f "$f" ]] || continue
        awk -v name="${f##*/}" '{ sub(/\r$/, "") } $0 == "" || /^#/ { next } { print name "\t" $0 }' "$f" >>"$marks"
    done

    sort -t$'\t' -k2,2 -k3,3 -k4,4n -k5,5 -k1,1 "$recs" | awk '!seen[$0]++' >"$work/sorted"
    awk -v all="$ALL" "$VERDICT" pass=1 "$marks" pass=2 "$work/sorted"
}

# ---------------------------------------------------------------------------
# --self-test: a fixture tree with every shape above, the exact output, and
# then the same tree with its holes closed.
# ---------------------------------------------------------------------------
self_test() {
    local fix out rc want
    fix="$(mktemp -d)"
    # shellcheck disable=SC2064  # expand now: the path is fixed from here on
    trap "rm -rf '$fix'" EXIT

    mkdir -p "$fix/kernel/src/proc" "$fix/kernel-shared/src" "$fix/tests" \
        "$fix/servers/alpha/src" "$fix/servers/alpha/tests" "$fix/servers/alpha/target/debug" \
        "$fix/drivers/vdev/src" "$fix/drivers/rtlib/src" \
        "$fix/userland/init/src" "$fix/userland/cprog" "$fix/userland/asm"

    # The slot chain: servers/alpha is slot 1 = ALPHA_PROC_NR = "alpha", and
    # drivers/vdev speaks as "vd", not as its directory name.
    cat >"$fix/kernel/build.rs" <<'EOF'
let servers = [
    ("fx-alpha", workspace.join("servers/alpha"), 1), // ALPHA_PROC_NR
    (
        "fx-vdev",
        workspace.join("drivers/vdev"),
        2,
    ), // VDEV_PROC_NR
    ("fx-init", workspace.join("userland/init"), 3),
    ("fx-worker", workspace.join("userland/worker"), -1),
];
EOF
    cat >"$fix/kernel-shared/src/com.rs" <<'EOF'
pub const ALPHA_PROC_NR: ProcNr = ProcNr::new(1);
pub const VDEV_PROC_NR: ProcNr = ProcNr::new(2);
pub const INIT_PROC_NR: ProcNr = ProcNr::new(3);
EOF
    cat >"$fix/kernel/src/proc/table.rs" <<'EOF'
    BootEntry {
        nr: ALPHA_PROC_NR,
        name: b"alpha",
    },
    BootEntry {
        nr: VDEV_PROC_NR,
        name: b"vd",
    },
    BootEntry {
        nr: INIT_PROC_NR,
        name: b"init",
    },
EOF
    # The kernel: verbatim, and covered.
    cat >"$fix/kernel/src/main.rs" <<'EOF'
fn fb(out: &mut Uart) { let _ = writeln!(out, "[kern] FAIL {why}"); }
EOF

    # A diag server.
    cat >"$fix/servers/alpha/src/main.rs" <<'EOF'
//! `[diag alpha] doc FAIL` in a doc comment is not a line.
use rt::{diag_fmt, diag_print};
const KBD_FAIL: i32 = 1; // "line comment FAIL"
/* "block comment FAIL" /* "nested FAIL" */ "still a comment FAIL" */
fn run(rc: i32, q: char) {
    diag_fmt(format_args!("one FAIL rc={rc}"));
    diag_fmt(format_args!("two FAIL rc={rc}"));
    diag_fmt(format_args!(
        "two FAIL setup"
    ));
    diag_print("three FAIL bad");
    diag_fmt(format_args!("three FAIL {x}"));
    diag_print("four FAIL a");
    diag_print("four FAIL b");
    let _ = dump("KBD_FAIL");
    if q == '"' { diag_print("FAIL bare"); }
    diag_print(concat!("five ", "FAIL", " joined"));
    let _ = write!(f, " FAIL tail");
}
#[cfg(not(test))]
fn live() { diag_print("six FAIL live"); }
#[cfg(test)]
mod tests {
    #[test]
    fn t() { assert_eq!(line(), "seven FAIL only a host test prints"); }
}
EOF
    echo 'fn t() { panic!("eight FAIL in a tests/ directory"); }' >"$fix/servers/alpha/tests/it.rs"
    echo 'fn t() { diag_print("nine FAIL under target/"); }' >"$fix/servers/alpha/target/debug/gen.rs"

    # A driver whose name is not its directory, printing a line another crate's
    # marker must NOT cover, and linking a library.
    printf '[package]\nname = "fx-vdev"\n[dependencies]\nfx-rtlib = { path = "../rtlib" }\n' \
        >"$fix/drivers/vdev/Cargo.toml"
    cat >"$fix/drivers/vdev/src/main.rs" <<'EOF'
use rt::diag_fmt;
fn up(rc: i32) { diag_fmt(format_args!("one FAIL rc={rc}")); }
EOF
    printf '[package]\nname = "fx-rtlib"\n' >"$fix/drivers/rtlib/Cargo.toml"
    cat >"$fix/drivers/rtlib/src/lib.rs" <<'EOF'
use rt::diag_fmt;
pub fn adopt(s: u32) { diag_fmt(format_args!("lib FAIL step={s}")); }
pub fn other() { diag_fmt(format_args!("lib2 FAIL")); }
EOF

    # A verbatim program with a line builder.
    cat >"$fix/userland/init/src/main.rs" <<'EOF'
// diag_print is named here in a comment only: init does not speak through it.
const KBD: &[u8] = b"kbd";
fn report(vfs: u32, marker: &[u8], what: &[u8]) {
    let mut line = [0u8; 64];
    let mut n = append(&mut line, 0, b"fx init: ");
    n = append(&mut line, n, marker);
    n = append(&mut line, n, b" FAIL ");
    n = append(&mut line, n, what);
}
fn probe(vfs: u32, marker: &[u8]) {
    report(vfs, marker, b"x");
}
fn main() {
    report(1, b"fs.read", b"open");
    probe(1, KBD);
    probe(1, pick());
    write(b"fx init: whole FAIL\n");
}
EOF

    # C: a helper read through `begin`, a `%s` argument, a format field.
    cat >"$fix/userland/cprog/cprog.c" <<'EOF'
/* "c comment FAIL" */
static void put_str(const char *s) { out(s); }
static void begin(const char *name)
{
	len = 0;
	put_str("fx cprog: ");
	put_str(name);
	put_str(" ");
}
static void fail(const char *name, const char *what)
{
	begin(name);
	put_str("FAIL ");
	put_str(what);
}
int main(void)
{
	if (p == MAP_FAILED)
		fail("mmap", "map");
	fail("brk", "grow");
	printf("fx cprog: iov %s\n", ok ? "ok" : "FAIL");
	printf("fx cprog: errno "
	       "FAIL n=%d\n", n);
	return 0;
}
EOF
    printf '\t.asciz "asm FAIL"\n' >"$fix/userland/asm/x.S"

    cat >"$fix/tests/qemu-boot.forbidden" <<'EOF'
# A comment is not a marker: [diag alpha] two FAIL

[diag alpha] one FAIL
[diag alpha] three FAIL bad
[diag alpha] four FAIL a
lib FAIL
kbd FAIL
[kern] FAIL
fx init: whole FAIL
EOF
    printf 'fx cprog: mmap FAIL\nfx cprog: errno FAIL\n' >"$fix/tests/qemu-boot.gpu.forbidden"

    want="$(
        printf '%s\t%s\n' \
            'drivers/rtlib/src/lib.rs:3' '[diag vd] lib2 FAIL' \
            'drivers/vdev/src/main.rs:2' '[diag vd] one FAIL' \
            'servers/alpha/src/main.rs:16' '[diag alpha] FAIL' \
            'servers/alpha/src/main.rs:17' '[diag alpha] five FAIL' \
            'servers/alpha/src/main.rs:21' '[diag alpha] six FAIL' \
            'servers/alpha/src/main.rs:7' '[diag alpha] two FAIL' \
            'userland/cprog/cprog.c:20' 'fx cprog: brk FAIL' \
            'userland/cprog/cprog.c:21' 'fx cprog: iov FAIL' \
            'userland/init/src/main.rs:14' 'fx init: fs.read FAIL'
        echo '# partially covered -- a marker reaches the family, but not the variant shown'
        printf '%s\t%s\t%s\n' \
            'servers/alpha/src/main.rs:14' '[diag alpha] four FAIL b' 'uncovered' \
            'servers/alpha/src/main.rs:12' '[diag alpha] three FAIL' 'only: [diag alpha] three FAIL bad (qemu-boot.forbidden)'
        echo '# could not derive -- read the source'
        printf '%s\t%s\n' \
            'servers/alpha/src/main.rs:18' 'a fragment of a line assembled elsewhere: " FAIL tail"' \
            'userland/asm/x.S:1' 'assembly source holds FAIL and is not parsed' \
            'userland/init/src/main.rs:16' 'argument 2 of probe() is not a literal, a const or a parameter'
    )"
    rc=0
    out="$("$0" --root "$fix" 2>/dev/null)" || rc=$?
    if [[ "$rc" -ne 1 || "$out" != "$want" ]]; then
        echo "self-test FAILED: the fixture tree (exit $rc, want 1)" >&2
        diff <(echo "$want") <(echo "$out") >&2 || true
        exit 1
    fi

    # --all names the verdict of every site, the ignored literal included.
    rc=0
    out="$("$0" --all --root "$fix" 2>/dev/null)" || rc=$?
    want="$(
        printf '%s\t%s\t%s\n' \
            'covered:qemu-boot.forbidden' 'drivers/rtlib/src/lib.rs:2' '[diag vd] lib FAIL step=' \
            'ignored' 'servers/alpha/src/main.rs:15' 'KBD_FAIL' \
            'covered:qemu-boot.forbidden' 'userland/init/src/main.rs:15' 'fx init: kbd FAIL' \
            'covered:qemu-boot.gpu.forbidden' 'userland/cprog/cprog.c:19' 'fx cprog: mmap FAIL' \
            'covered:qemu-boot.gpu.forbidden' 'userland/cprog/cprog.c:22' 'fx cprog: errno FAIL n=' \
            'partial:[diag alpha] three FAIL bad (qemu-boot.forbidden)' 'servers/alpha/src/main.rs:12' '[diag alpha] three FAIL' \
            'uncovered' 'servers/alpha/src/main.rs:9' '[diag alpha] two FAIL setup'
    )"
    if [[ "$rc" -ne 1 ]]; then
        echo "self-test FAILED: --all on the fixture tree exited $rc, want 1" >&2
        exit 1
    fi
    while IFS= read -r line; do
        if ! grep -qxF -- "$line" <<<"$out"; then
            echo "self-test FAILED: --all is missing: $line" >&2
            echo "$out" >&2
            exit 1
        fi
    done <<<"$want"
    if grep -qE 'seven FAIL|eight FAIL|nine FAIL|comment FAIL|nested FAIL|doc FAIL' <<<"$out"; then
        echo "self-test FAILED: --all shows a comment, a test or a skipped directory" >&2
        echo "$out" >&2
        exit 1
    fi

    # Close every hole: forbid what was uncovered, drop what was underivable.
    cat >>"$fix/tests/qemu-boot.forbidden" <<'EOF'
[diag vd] lib2 FAIL
[diag vd] one FAIL
[diag alpha] FAIL
[diag alpha] five FAIL
[diag alpha] six FAIL
[diag alpha] two FAIL
[diag alpha] four FAIL
fx cprog: brk FAIL
fx cprog: iov FAIL
fx init: fs.read FAIL
EOF
    rm "$fix/userland/asm/x.S"
    grep -v -e 'FAIL tail' "$fix/servers/alpha/src/main.rs" >"$fix/alpha.rs"
    mv "$fix/alpha.rs" "$fix/servers/alpha/src/main.rs"
    grep -v -e 'pick()' "$fix/userland/init/src/main.rs" >"$fix/init.rs"
    mv "$fix/init.rs" "$fix/userland/init/src/main.rs"
    want="$(
        echo '# partially covered -- a marker reaches the family, but not the variant shown'
        printf '%s\t%s\t%s\n' \
            'servers/alpha/src/main.rs:12' '[diag alpha] three FAIL' 'only: [diag alpha] three FAIL bad (qemu-boot.forbidden)'
    )"
    rc=0
    out="$("$0" --root "$fix" 2>/dev/null)" || rc=$?
    if [[ "$rc" -ne 0 || "$out" != "$want" ]]; then
        echo "self-test FAILED: the closed tree (exit $rc, want 0)" >&2
        diff <(echo "$want") <(echo "$out") >&2 || true
        exit 1
    fi

    # A diag crate with no boot slot cannot be given a prefix.
    grep -v -e 'servers/alpha' "$fix/kernel/build.rs" >"$fix/build.rs"
    mv "$fix/build.rs" "$fix/kernel/build.rs"
    rc=0
    out="$("$0" --root "$fix" 2>/dev/null)" || rc=$?
    if [[ "$rc" -ne 1 ]] || ! grep -qF 'no boot slot in kernel/build.rs: "one FAIL rc="' <<<"$out"; then
        echo "self-test FAILED: a diag crate with no boot slot was not reported (exit $rc)" >&2
        echo "$out" >&2
        exit 1
    fi

    # Usage errors.
    rc=0
    "$0" --bogus >/dev/null 2>&1 || rc=$?
    if [[ "$rc" -ne 64 ]]; then
        echo "self-test FAILED: an unknown option exited $rc, want 64" >&2
        exit 1
    fi
    rc=0
    "$0" --root >/dev/null 2>&1 || rc=$?
    if [[ "$rc" -ne 64 ]]; then
        echo "self-test FAILED: --root without a directory exited $rc, want 64" >&2
        exit 1
    fi

    echo "self-test passed"
}

ALL=0
ROOT=""
SELF=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --all) ALL=1 ;;
        --self-test) SELF=1 ;;
        --root)
            if [[ $# -lt 2 ]]; then
                echo "$USAGE" >&2
                exit 64
            fi
            ROOT="$2"
            shift
            ;;
        -h | --help)
            echo "$USAGE"
            exit 0
            ;;
        *)
            echo "$USAGE" >&2
            exit 64
            ;;
    esac
    shift
done

if [[ "$SELF" -eq 1 ]]; then
    if [[ "$ALL" -eq 1 || -n "$ROOT" ]]; then
        echo "$USAGE" >&2
        exit 64
    fi
    self_test
    exit 0
fi

if [[ -z "$ROOT" ]]; then ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"; fi
if [[ ! -d "$ROOT" ]]; then
    echo "error: not a directory: $ROOT" >&2
    exit 66
fi
ROOT="${ROOT%/}"

WORK="$(mktemp -d)"
# shellcheck disable=SC2064  # expand now: the path is fixed from here on
trap "rm -rf '$WORK'" EXIT
run "$WORK"
