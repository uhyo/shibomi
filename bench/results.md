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
