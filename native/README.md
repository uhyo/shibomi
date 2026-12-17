# shibomi-native (prototype)

A Rust port of shibomi's renaming: scope analysis with [oxc](https://oxc.rs) and the same compression-guided search
as `src/search.mjs`. It writes the renamed file; checking it is left to the JS verifier (`src/verify.mjs`).

```sh
cargo build --release            # needs rustc 1.98 or newer (oxc 0.163)
target/release/shibomi-native in.js -o out.js --source-type module [--passes 12] [--starts input,frequency]
                                 [--candidates 10] [--threads N] [--serial] [--dump analysis.txt]
```

A JSON report goes to stderr. The terser start is not ported.

## What is the same as the JS version

- **Analysis.** `--dump` prints every binding (name, references, fixed reason, occurrence positions and kinds) and its
  conflict set. `node scripts/dump-analysis.mjs in.js` prints the same table from the Babel analysis. On rk-counter,
  rk-all, preact, lodash, vue, react, zod, d3 and three the two tables are identical.
- **Search.** Same order, candidates, window and dictionary. The candidates of one binding are estimated in parallel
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

## Experimental: incremental cost model (`--estimator model`)

Instead of compressing each candidate with zlib, `src/model.rs` parses the file once the way zlib level 6 does
(lazy matching, chain 128), prices tokens from whole-file frequencies, and for each candidate re-parses only small
windows: around the renamed occurrences, around matches that copied from them, and around later text that now
equals the renamed text. A window ends where its parse lines up with the baseline again.

Environment knobs: `SHIBOMI_MINW` (8), `SHIBOMI_MAXW` (4096), `SHIBOMI_READERS` (1), `SHIBOMI_PARTNERS` (8),
`SHIBOMI_TOPK` (0; with k > 0 the model ranks candidates and real zlib checks the current name and the top k),
`SHIBOMI_PROF` (print time spent updating the baseline after a rename).

4 passes, 2 starts, 4 cores, `--source-type module`; saving relative to the zlib estimator, Node gzip, all outputs
verified. After an accepted rename the baseline is patched where the windows changed (tokens, costs, the list of
matches by source position, occurrence positions shift); only the 3-byte index is rebuilt when a name's length
changes. `SHIBOMI_CHECK=1` checks the patched state against a full rebuild after every rename.

| bundle | zlib | model | model + zlib check of top 1 |
| --- | --- | --- | --- |
| rk-counter | 2.0 s, −259 B | 0.4 s, 84% | 0.8 s, 100% |
| rk-ssr | 1.2 s, −214 B | 0.2 s, 67% | 0.5 s, 101% |
| rk-all | 8.9 s, −891 B | 1.0 s, 88% | 2.6 s, 100% |
| preact | 0.8 s, −149 B | 0.2 s, 60% | 0.5 s, 120% |
| lodash | 19.6 s, −314 B | 2.6 s, 68% | 7.6 s, 123% |
| vue | 26.1 s, −2447 B | 2.6 s, 81% | 8.8 s, 93% |
| react | 40.2 s, −2034 B | 3.3 s, 36% | 12.7 s, 80% |
| zod | 17.5 s, −2081 B | 3.7 s, 43% | 7.8 s, 83% |
| d3 | 46.2 s, −4297 B | 6.6 s, 57% | 16.8 s, 84% |
| three | 34.7 s, −7072 B | 8.8 s, 72% | 19.7 s, 92% |

Before the patching (rebuilding tokens, costs and the match list over the whole file after every rename), the
model took 7.9 s on react and 33.4 s on three. With the zlib check, most of the remaining time is the zlib runs.
The model alone still loses much of the saving on some large files (react, zod); why is not known yet.
