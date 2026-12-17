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
