# Results (2026-12-17)

Inputs are esbuild bundles (`format: 'esm'`, `minify: true`, `target: 'es2022'`, production defines) of:
riakuto 0.4 + unreleased fixes (Counter app, Counter SSR, everything-included), preact + preact/hooks, lodash-es,
vue (runtime), react + react-dom + react-dom/client, zod, d3, three. Sizes are gzip level 6 bytes (Node's zlib).

shibomi was run with all three starts (`input`, `frequency`, `terser`), 150 seconds each on one core, best verified
result kept (`node bench/run.mjs <file> --seconds 150 --passes 100000`). Raw numbers: `results-2026-12-17.jsonl`.

| Bundle | esbuild | terser (mangle only, on esbuild output) | shibomi on esbuild output | vs esbuild |
| --- | ---: | ---: | ---: | ---: |
| riakuto Counter | 11,480 | 11,393 | 11,051 | −429 (−3.7%) |
| riakuto Counter SSR | 9,386 | 9,280 | 9,048 | −338 (−3.6%) |
| riakuto everything | 22,446 | 21,853 | 21,335 | −1,111 (−4.9%) |
| preact | 6,417 | 6,293 | 6,189 | −228 (−3.6%) |
| lodash-es | 30,419 | 30,501 | 29,953 | −466 (−1.5%) |
| vue | 48,230 | 46,301 | 45,651 | −2,579 (−5.3%) |
| react + react-dom | 69,046 | 68,336 | 66,936 | −2,110 (−3.1%) |
| zod | 94,971 | 92,050 | 92,589 | −2,382 (−2.5%) |
| d3 | 95,747 | 93,296 | 91,729 | −4,018 (−4.2%) |
| three | 191,712 | 187,529 | 184,000 | −7,712 (−4.0%) |

Every output passed the independent check. Runtime checks gave the same results as the esbuild output for lodash-es,
zod, vue, preact, d3 and three (small API calls), the riakuto Counter and a React counter app (render and two clicks
in jsdom), and the riakuto SSR render.

**zod is the one bundle where terser beats shibomi.** Most of terser's lead there is not names: putting terser's names
into esbuild's code gives 93,309, while terser's own reprint of the same code gives 92,050 (−1,259). For vue, d3 and
riakuto the reprint is worth under 20 B. Running shibomi on terser's output instead gives 91,499 for zod.

**Default settings** (12 passes, starts `input,frequency`): riakuto Counter −347 B in 41 s, riakuto everything
−1,063 B in 2 min 56 s (four jobs sharing four cores). Output is byte-identical between runs.

**Brotli target** (`--target brotli`, quality 11): riakuto everything 20,391 → 19,619 (−772), vue 43,248 → 41,630
(−1,618, 6 passes), lodash-es 26,464 → 26,464 (no pass improved brotli, so the input is returned unchanged; names
chosen for gzip make lodash-es 321 B larger under brotli).

**Which start wins** varies: `input` for riakuto Counter, Counter SSR, lodash-es, vue, react, zod; `frequency` for
riakuto everything and preact; `terser` for d3 and three. Differences between starts are up to 0.8%.

## Shape changes (`--shape`)

Each kind run alone on the esbuild output (`shape()`, 6 passes, 4 cores), before any renaming. Change in gzip level 6
bytes / brotli 11 bytes, and time. "—" means the search kept the input (nothing smaller found).

| Bundle | `order` | `eq` | `const` | `chain` | `branch` | `quote` | eq+const+chain+branch |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| preact | −62 / −16, 0.6 s | — | −6 / −9 | — | −6 / 0 | — | −14 / −5 |
| lodash-es | −668 / −119, 7.9 s | −26 / +73 | −12 / −19 | −9 / +15 | — | — | −47 / −29 |
| vue | −491 / −289, 7.3 s | −10 / −53 | −4 / −21 | −7 / −141 | −21 / −6 | — | −44 / −23 |
| react + react-dom | −940 / −240, 15.8 s | −67 / +149 | −15 / +55 | −69 / +14 | −92 / +39 | −3 / +16 | −223 / +63 |
| zod | −1,012 / −305, 9.8 s | −13 / +96 | −1 / +22 | −3 / −20 | −16 / +8 | −1 / −33 | −37 / +59 |
| d3 | −2,076 / −845, 19.3 s | −36 / −66 | −55 / −117 | — | −16 / −124 | — | −105 / −89 |
| three | −866 / −282, 11.9 s | −25 / +118 | −19 / +167 | −3 / −9 | −72 / +67 | −1 / +54 | −110 / +114 |

The expression kinds take 0.1–3.8 s together. They are searched for gzip only, and their brotli changes go both ways.

**Tried and dropped:**

- **Quotes** (`'x'` ↔ `"x"`): a few bytes at most, often worse in brotli. Kept as a kind, off by default.
- **One fixed rule everywhere** (always constant first, always `a<b` rather than `b>a`): larger than leaving the input
  as it was in our tries. Choosing per site is what helps.
- **Pricing a move by re-compressing the whole region it crosses**: found more on vue (−807 instead of −531) but took
  about 90 s instead of 7 s; the default prices only the text near the two ends and the matches the move disturbs.
- **Object properties and class members** are not reordered: the order is observable (`Object.keys`, `for in`, class
  field initialization).

End to end (`--shape` + renaming vs renaming alone), runtime checks and source maps: README.

## Brotli and both targets (`--target`, 2026-12-17)

`native`, 12 passes, starts `input,frequency`, 4 cores. Sizes are gzip / brotli bytes from Node's zlib (gzip level 6,
brotli quality 11); the native binary's own gzip numbers (standard zlib, raw DEFLATE) differ from Node's by up to about
200 B on the larger files, which is why a few targets look slightly off here.

| Bundle | esbuild | `gzip` (before) | `brotli` | `both` |
| --- | ---: | ---: | ---: | ---: |
| riakuto Counter | 11,069 / 10,111 | 10,780 / 9,889 (−2.2%) | 10,815 / 9,867 (−2.4%) | 10,796 / 9,869 (−2.4%) |
| riakuto Counter SSR | 9,215 / 8,352 | 8,942 / 8,125 (−2.7%) | 8,979 / 8,140 (−2.5%) | 8,951 / 8,118 (−2.8%) |
| riakuto everything | 21,878 / 19,897 | 20,680 / 18,989 (−4.6%) | 20,882 / 19,020 (−4.4%) | 20,774 / 18,995 (−4.5%) |
| preact | 6,417 / 5,845 | 6,189 / 5,712 (−2.3%) | 6,237 / 5,696 (−2.5%) | 6,217 / 5,707 (−2.4%) |
| lodash-es | 30,419 / 26,464 | 29,232 / 26,133 (−1.3%) | 29,995 / 25,934 (−2.0%) | 29,644 / 26,100 (−1.4%) |
| vue | 48,230 / 43,248 | 45,047 / 41,192 (−4.8%) | 45,636 / 40,925 (−5.4%) | 45,159 / 40,973 (−5.3%) |
| react + react-dom | 69,046 / 59,255 | 65,963 / 57,720 (−2.6%) | 66,918 / 57,262 (−3.4%) | 66,472 / 57,469 (−3.0%) |
| zod | 94,971 / 77,870 | 92,284 / 76,448 (−1.8%) | 92,981 / 76,035 (−2.4%) | 92,656 / 76,269 (−2.1%) |
| d3 | 95,747 / 80,930 | 90,198 / 78,224 (−3.3%) | 91,431 / 76,835 (−5.1%) | 90,298 / 77,069 (−4.8%) |
| three | 191,712 / 155,549 | 182,598 / 150,862 (−3.0%) | 184,900 / 149,219 (−4.1%) | 183,308 / 149,576 (−3.8%) |

Run time (whole CLI run, including the JS verifier):

| Bundle | `gzip` | `brotli` | `both` | `gzip` + `--shape` | `brotli` + `--shape` | `both` + `--shape` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| riakuto Counter | 3 s | 4 s | 6 s | 4 s | 6 s | 9 s |
| riakuto Counter SSR | 2 s | 2 s | 3 s | 2 s | 3 s | 3 s |
| riakuto everything | 10 s | 10 s | 17 s | 10 s | 14 s | 22 s |
| preact | 2 s | 2 s | 4 s | 3 s | 3 s | 6 s |
| lodash-es | 24 s | 25 s | 44 s | 39 s | 51 s | 80 s |
| vue | 25 s | 34 s | 53 s | 35 s | 58 s | 91 s |
| react + react-dom | 42 s | 52 s | 126 s | 59 s | 113 s | 173 s |
| zod | 33 s | 72 s | 106 s | 48 s | 114 s | 167 s |
| d3 | 54 s | 104 s | 152 s | 109 s | 173 s | 252 s |
| three | 73 s | 177 s | 234 s | 126 s | 227 s | 284 s |

What `--shape` changed after renaming, against the same target without it (gzip / brotli bytes). The shape step keeps
a change only if the chosen target is not larger before renaming; renaming afterwards can still undo that, which
happened in four of the 30 cells for the chosen target (gzip on riakuto everything, brotli on riakuto Counter and three,
brotli under `both` on riakuto Counter):

| Bundle | `gzip` | `brotli` | `both` |
| --- | ---: | ---: | ---: |
| riakuto Counter | −8 / +1 | +5 / +7 | −3 / +7 |
| riakuto Counter SSR | −21 / +8 | −32 / −28 | −14 / −1 |
| riakuto everything | +51 / +80 | ±0 / ±0 | ±0 / ±0 |
| preact | −47 / −50 | −34 / −28 | −82 / −53 |
| lodash-es | −531 / −245 | −257 / −135 | −438 / −242 |
| vue | −174 / +31 | −99 / −14 | −55 / −78 |
| react + react-dom | −545 / −121 | −206 / −117 | −449 / −184 |
| zod | −844 / −391 | −284 / −127 | −844 / −551 |
| d3 | −1371 / −440 | −341 / −147 | −1244 / −362 |
| three | −271 / +399 | +105 / +334 | −160 / −124 |


Runtime checks (`node`, no DOM): riakuto SSR render, riakuto everything (elements, Children), preact (h, cloneElement),
lodash-es (17 functions), vue (reactivity, computed, compile, h), zod (parse success and failure messages), d3 (scales,
formats, csv, hierarchy, shapes) and three (vectors, matrices, geometry, color) gave the same results as the esbuild
output for every target, with and without `--shape`.

