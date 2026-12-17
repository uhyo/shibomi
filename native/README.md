# shibomi-native (prototype)

A Rust port of shibomi's renaming: scope analysis with [oxc](https://oxc.rs) and the same compression-guided search
as `src/search.mjs`. It writes the renamed file; checking it is left to the JS verifier (`src/verify.mjs`).

```sh
cargo build --release            # needs rustc 1.98 or newer (oxc 0.163)
target/release/shibomi-native in.js -o out.js --source-type module [--passes 6] [--starts input,frequency]
                                 [--candidates 10] [--threads N] [--serial] [--dump analysis.txt] [--names names.json]
```

`--target gzip|brotli|both` (default gzip) picks what the search makes smaller; see "Brotli and both" below.
`--sizes file…` prints each file's gzip (level 6, raw DEFLATE) and Brotli (quality 11) sizes as this crate measures
them (a testing aid; Node's zlib and Brotli give slightly different numbers on large files).

`--names` writes the chosen name of every binding, in analysis order, as a JSON array. The JS side (`--native` in the
CLI, `native` in the plugin) uses it to check the result with its own verifier and to build source maps.

A JSON report goes to stderr. The terser start is not ported.

`--choices sites.json --choices-out result.json` runs the shape search instead of renaming (used by `--shape`):
`sites.json` is `{"sites": [[start, end, [alternatives…]]…], "lists": [[[start, end, movable]…]…]}` in byte
offsets, written by `src/shape.mjs`; the result is the chosen alternative of every site and the new order of every
list. `SHIBOMI_NEIGHBORS` (default 8) sets how many likely places each function is tried at per pass.

## Release builds

The npm packages carry one binary per platform (see `src/platforms.mjs` and `.github/workflows/release.yml`).
zlib is built from `libz-sys`'s bundled source and linked in, so the binary needs no libz where it runs. Linux
binaries target musl and are fully static, so they run on glibc and musl systems alike; on musl the binary uses
mimalloc, because musl's allocator made the search about 7 times slower (rollup's 430 KB bundle, 3 passes: 71 s
against 10 s). The static build, the musl build and the earlier dynamically linked build wrote byte-identical
output on the bundles tried.

## What is the same as the JS version

- **Analysis.** `--dump` prints every binding (name, references, fixed reason, occurrence positions and kinds) and its
  conflict set. `node scripts/dump-analysis.mjs in.js` prints the same table from the Babel analysis. On rk-counter,
  rk-all, preact, lodash, vue, react, zod, d3 and three the two tables are identical. (Until 2026-12-17 oxc's
`ExportDeclaration` node hid `export function f` / `export const x` from the Rust analysis, so those names were not
kept; bundles that end in an `export { … }` list were not affected.)
- **Search.** Same order, candidates, window and dictionary (the default `model` estimator adds name swaps; see
  "Name swaps" below). The candidates of one binding are estimated in parallel
  and the first strictly smaller one wins, as in a serial run, so the output does not depend on the number of threads
  (`--serial` gives byte-identical output).

## What differs: the compressor behind the estimate

Node's zlib is Chromium's fork, which hashes differently from standard zlib, so the two compress the same text to
slightly different sizes and the search picks slightly different names. This crate links standard zlib through
`flate2`. Building `flate2` with the `zlib-rs` feature instead uses zlib-rs, which is about 1.8 times faster but
compresses differently again.

## Results (2026-12-17, 4 cores, 2 starts, 4 passes)

Wall time in seconds. All outputs passed `sameProgram`.

| Bundle | JS (Node zlib) | Rust, zlib | Rust, zlib-rs |
| --- | ---: | ---: | ---: |
| rk-counter | 4.6 | 2.0 | 1.3 |
| rk-all | 15.5 | 7.1 | 4.4 |
| preact | 2.3 | 0.8 | 0.6 |
| lodash | 50.5 | 20.0 | 13.3 |
| vue | 55.3 | 26.2 | 15.3 |
| react | 83.5 | 40.3 | 23.9 |
| zod | 38.8 | 17.5 | 12.5 |
| d3 | 108.2 | 46.0 | 30.8 |
| three | 75.5 | 34.7 | 23.6 |

CPU time per unit of work is only about 1.25 times lower than JS with zlib (about 2 times with zlib-rs): most of the
wall-time gain comes from using all cores, because the time goes to DEFLATE, which is native code in both.

Gzip saving against esbuild's names, each measured with the compressor it searched with:

| Bundle | JS, Node zlib | Rust, standard zlib |
| --- | ---: | ---: |
| rk-all | −918 | −939 |
| lodash | −413 | −437 |
| vue | −2,579 | −2,552 |
| react | −2,187 | −2,204 |
| zod | −2,261 | −2,107 |
| d3 | −4,541 | −4,081 |
| three | −7,575 | −6,621 |

Names tuned for one zlib keep most but not all of their gain under another: the zlib-rs outputs, measured with
standard zlib, save 8–37% less (mostly 15–18%) than the standard-zlib outputs. The other way round, the JS outputs
measured with standard zlib save about as much as the Rust ones on three (−6,618) and a little less elsewhere.

## Default estimator: incremental cost model (`--estimator model`)

Since 2026-12-17 this is the default; `--estimator zlib` keeps the original method (the tables above use it).
The JS CLI in the repository root still uses zlib.

Instead of compressing each candidate with zlib, `src/model.rs` parses the file once the way zlib level 6 does
(lazy matching, chain 128), prices tokens from whole-file frequencies, and for each candidate re-parses only small
windows: around the renamed occurrences, around matches that copied from them, and around later text that now
equals the renamed text. A window ends where its parse lines up with the baseline again.

Environment knobs: `SHIBOMI_MINW` (8), `SHIBOMI_MAXW` (4096), `SHIBOMI_READERS` (1), `SHIBOMI_PARTNERS` (8),
`SHIBOMI_PROF` (print time spent updating the baseline after a rename).

4 passes, 2 starts, 4 cores, `--source-type module`; saving relative to the zlib estimator, Node gzip, all outputs
verified. After an accepted rename the baseline is patched where the windows changed (tokens, costs, the list of
matches by source position, occurrence positions shift); only the 3-byte index is rebuilt when a name's length
changes. `SHIBOMI_CHECK=1` checks the patched state against a full rebuild after every rename.

| bundle | zlib estimator | model | model + zlib check of top 1 |
| --- | --- | --- | --- |
| rk-counter | 2.0 s, −259 B | 0.6 s, −326 B | 1.0 s, −295 B |
| rk-ssr | 1.2 s, −214 B | 0.4 s, −278 B | 0.6 s, −242 B |
| rk-all | 8.9 s, −891 B | 1.6 s, −1130 B | 3.1 s, −996 B |
| preact | 0.8 s, −149 B | 0.3 s, −229 B | 0.5 s, −189 B |
| lodash | 19.6 s, −314 B | 4.3 s, −943 B | 8.4 s, −643 B |
| vue | 26.1 s, −2447 B | 4.3 s, −2978 B | 9.6 s, −2656 B |
| react | 40.2 s, −2034 B | 6.3 s, −2814 B | 13.7 s, −2386 B |
| zod | 17.5 s, −2081 B | 5.2 s, −2534 B | 7.8 s, −2311 B |
| d3 | 46.2 s, −4297 B | 10.6 s, −5096 B | 21.6 s, −4764 B |
| three | 34.7 s, −7072 B | 13.0 s, −8621 B | 19.5 s, −7389 B |

The model saves more than the zlib estimator on every bundle, also with gzip -9 and Brotli 11 (for example react:
gzip 2.9% → 4.1%, Brotli 1.2% → 2.2%; lodash Brotli −1.6% → +0.7%).

Why it beats real zlib: `SHIBOMI_DIAG=N` compares, for the first N bindings, each candidate's model estimate with
the true change of the whole file's gzip size. On react (1485 candidates) the model is off by 1.4 B on average
with the right sign 96% of the time; the zlib estimator, which compresses only a slice with a 32K dictionary,
is off by 5.7 B with a −4.9 B bias. Picking each binding's best candidate by the model gets −177 B of the
possible −207 B; the zlib estimator gets −144 B.

An earlier version mapped a window that started exactly at an occurrence to nothing and silently skipped the
rest of the trial; that bug, not the cost model, was why the model lost saving on large files.

## Name swaps (2026-12-17)

Renaming one binding at a time to a free name gets stuck: the name that would compress best for a binding is often
already used by another binding it conflicts with. With the `model` estimator each binding now also tries up to
`SHIBOMI_SWAPS` (default 3; 0 turns it off) swaps: it takes a name of the same length held by exactly one conflicting
binding, which takes its name in return. The names offered are the ones written most often after and before the same
3 bytes elsewhere in the file (the binding's own neighbours, sampled at up to 48 occurrences). A swap is scored with
one trial over the occurrences of both bindings and accepted like a rename. Names of globals the file reads (free
references) are never swapped, because conflict sets do not cover them.

The same search was also tried with these, which did not pay for their time and are left off: more passes (60 passes
barely beat 12), offering those context names as extra renames (`SHIBOMI_CTX`, default 0), a second reference trial
before a swap (`SHIBOMI_SWAPREF=1`), and skipping bindings whose neighbourhood did not change since the last pass.

`--starts` also takes `seed:N`: the input names with about a quarter of the bindings moved to a random free name
(deterministic for a given N). It is for measuring how much the result depends on the start, not for normal use.

Default settings (12 passes, starts `input,frequency`, 4 cores), Node gzip level 6 and Brotli quality 11, all outputs
verified with `sameProgram`:

| bundle | before (gzip) | swaps (gzip) | time | before (brotli target) | swaps (brotli target) | time |
| --- | ---: | ---: | --- | ---: | ---: | --- |
| rk-counter | 11,132 | 11,049 (−83) | 1.6 → 2.8 s | 10,244 | 10,185 (−59) | 1.1 → 3.3 s |
| rk-ssr | 9,108 | 9,057 (−51) | 0.9 → 1.7 s | 8,288 | 8,241 (−47) | 1.3 → 1.9 s |
| rk-all | 21,245 | 21,131 (−114) | 4.8 → 7.2 s | 19,483 | 19,320 (−163) | 5.4 → 8.4 s |
| preact | 6,189 | 6,133 (−56) | 0.8 → 1.7 s | 5,696 | 5,659 (−37) | 1.0 → 1.5 s |
| lodash | 29,232 | 28,995 (−237) | 13 → 22 s | 25,934 | 25,543 (−391) | 14 → 24 s |
| vue | 45,047 | 44,477 (−570) | 13 → 26 s | 40,925 | 40,529 (−396) | 17 → 27 s |
| react | 65,963 | 65,322 (−641) | 17 → 29 s | 57,262 | 56,646 (−616) | 27 → 44 s |
| zod | 92,284 | 91,855 (−429) | 15 → 24 s | 76,035 | 75,667 (−368) | 30 → 49 s |
| d3 | 90,198 | 88,495 (−1,703) | 28 → 43 s | 76,835 | 75,930 (−905) | 43 → 79 s |
| three | 182,598 | 181,227 (−1,371) | 37 → 57 s | 149,219 | 148,390 (−829) | 71 → 117 s |

Since then the default is 6 passes (12 with `--estimator zlib`, which has no swaps). At equal time, `--passes 6` with swaps takes about as long as 12 passes without and is smaller on all ten (for
example react 65,513, d3 88,649, three 181,356 gzip). Across five starts (`input`, `frequency`, `seed:1..3`) the whole
range moves down (on eight of ten bundles the worst start with swaps beats the best start without), but the spread
between starts does not narrow consistently: 0.1–1.0% of the gzip size before and after. Details: `bench/results.md`.

## Brotli and both (`--target`, 2026-12-17)

`--target brotli` runs the same search with a second cost model that imitates Brotli instead of zlib:

- **Window:** the whole file (Brotli's window is 4 MiB at quality 11), not 32 KiB.
- **Parse:** a lazy parse that chooses among matches by their estimated saving (match length × average literal cost
  minus the match's cost), not by length alone, and that tries the last distance first, as Brotli's distance cache
  makes a repeat almost free (a repeated distance may also copy just 2 bytes).
- **Costs:** literals are priced by 64 contexts (the classes of the two previous bytes, roughly Brotli's UTF-8 context
  mode), smoothed towards their overall frequency; matches by Brotli's insert-and-copy length codes and its distance
  buckets with extra bits. The baseline is parsed once with flat costs, the costs are taken from that parse, and the
  file is parsed again with them.
- **Windows of a trial** end only where the parse is back in step with the baseline and has the same last distance,
  since the next match's price depends on it.
- **Whole-file checks** use real Brotli (the `brotli` crate, quality 11, window 22) after every pass, on a separate
  thread while the next pass runs.

`--target both` keeps one state per model and scores a change by the sum of the two estimates; the whole-file check
keeps a pass only if neither real size is above the input's. `SHIBOMI_BOTH_TOL=bits` would also refuse single
changes that cost one compressor more than that (off by default: in tests it kept gzip about 0.5% larger without
helping Brotli). The shape search (`--choices`) takes `--target` too.

Brotli at quality 11 is not smooth: renaming one variable can move the output by ±40 bytes through the encoder's
block splitting and context clustering, which no local model sees (`SHIBOMI_DIAG` shows it: the model's estimates
correlate 0.5–0.8 with Brotli's real changes, against 0.99 for gzip). Greedy search with real Brotli on every
candidate (an upper-bound check, minutes per bundle) did no better than the model: from the gzip-optimized names it
reached preact 5,691 B and rk-counter 9,882 B, the model 5,696 B and 9,869 B.

Knobs: `SHIBOMI_BR_CHAIN` (128 candidates per position), `SHIBOMI_BR_WALK` (hash-group entries a trial looks at per
position, default the chain length; 48 is about 20% faster and about 0.2% larger on three), `SHIBOMI_BR_LAZY` (bits a
later match must save to replace a pending one, 0), `SHIBOMI_BR_ITER` (cost re-estimates of the baseline, 1),
`SHIBOMI_BR_MOVE_RANGE` (how far back the shape search's Brotli trials look, 256 KiB).

