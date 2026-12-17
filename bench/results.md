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
