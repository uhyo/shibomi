# shibomi

**Status: prototype.** Not published.

shibomi renames the local variables of an already-minified JavaScript file so that the file compresses smaller with
gzip (or brotli). It does not make the file shorter; it makes it more repetitive.

A minifier picks short names by counting uses. But a compressor does not care how long a name is so much as whether
the text around it has been seen before: `function(e,t){return e.x+t}` compresses well if the same spelling appeared
earlier. shibomi looks for those names by trying them and measuring.

On ten real bundles (riakuto, preact, lodash-es, vue, react + react-dom, zod, d3, three), shibomi run on esbuild's
minified output gave 1.5–5.3% smaller gzip than esbuild alone, and was smaller than terser's mangler on all but zod.
See [Results](#results).

## Usage

```sh
npm install
node bin/shibomi.mjs dist/bundle.min.js -o dist/bundle.shibomi.js
# gzip: 22446 -> 21391 B (-1055), best start: frequency
```

| Option | Default | |
| --- | --- | --- |
| `-o, --output <file>` | stdout | |
| `--target <gzip\|brotli>` | `gzip` | Compressor to optimize for. Use the one your server sends. |
| `--level <n>` | gzip 6, brotli 11 | Level to measure with. |
| `--start <list>` | `input,frequency` | Starting names: `input` (the names already in the file), `frequency` (most-used variable gets the shortest name), `terser` (terser's mangler; needs the optional `terser` dependency). Each start is searched and the smallest verified result wins. |
| `--passes <n>` | `12` | Most passes per start. More passes usually help a little more. |
| `--seconds <n>` | none | Also stop each start after this long. Makes the output depend on machine speed. |
| `--candidates <n>` | `10` | Names tried per variable per pass. |
| `--source-type <t>` | `auto` | `module` or `script`. `auto` treats a file with no `import`/`export` as a script and keeps its top-level names. Pass `module` for ES module bundles that have no exports. |
| `--report` | | JSON report on stderr. |
| `-v` | | Progress on stderr. |

As a library:

```js
import { rename } from 'shibomi'
const { code, report } = await rename(source, { target: 'gzip', starts: ['input', 'frequency'] })
```

## What it guarantees

- **Only local names change.** Property names, object keys, labels, globals, `import`/`export` names as seen from
  outside, and private `#names` are untouched. `{a}` becomes `{a:e}` and `export{a}` becomes `export{e as a}` where
  needed.
- **Left alone:** every binding a direct `eval` or a `with` statement can see; top-level bindings of scripts;
  `export const x` / `export function f` declarations.
- **Checked before writing.** The result is compared with the input by a second, independent scope analysis
  (espree + eslint-scope, while the renamer uses Babel): the two syntax trees must be identical except that each
  variable may have a different name, and every use must still point to the same variable. A result that fails the
  check is dropped.
- **Never larger.** The whole file is compressed after every pass, and the smallest version is kept, starting from
  the input itself.
- **Deterministic.** Without `--seconds`, the same input and options give the same output.

As with any minifier's name mangling, `Function.prototype.name`, `fn.toString()` and code that inspects its own
source can see the new names.

## How it works

1. **Scope analysis** (Babel) finds every binding, every place its name is written, and every other binding it must
   not share a name with (same scope, or a scope where one would shadow the other's use).
2. **Starting names** come from the input, from a frequency ranking, or from terser.
3. **Search.** Bindings are visited most-used first. For each one, up to 10 free names no longer than the current one
   are tried. Each try is scored by compressing only the text from the binding's first to last use plus 2 KiB, with
   the 32 KiB before it as a preset dictionary, which is close to what DEFLATE sees in the full file and about 6×
   cheaper than compressing the whole file. The best-scoring name is kept.
4. After each pass, the whole file is compressed with the real target and the best whole-file result is remembered.
   Passes repeat until `--passes` or nothing changes.
5. Each start runs in its own worker thread; the output does not depend on whether they run in parallel.

## Results

gzip bytes, 150 s per start, best of three starts. Details, runtime checks and brotli numbers: `bench/results.md`.

| Bundle | esbuild | terser | shibomi |
| --- | ---: | ---: | ---: |
| riakuto Counter | 11,480 | 11,393 | 11,051 (−3.7%) |
| riakuto everything | 22,446 | 21,853 | 21,335 (−4.9%) |
| preact | 6,417 | 6,293 | 6,189 (−3.6%) |
| lodash-es | 30,419 | 30,501 | 29,953 (−1.5%) |
| vue | 48,230 | 46,301 | 45,651 (−5.3%) |
| react + react-dom | 69,046 | 68,336 | 66,936 (−3.1%) |
| zod | 94,971 | 92,050 | 92,589 (−2.5%) |
| d3 | 95,747 | 93,296 | 91,729 (−4.2%) |
| three | 191,712 | 187,529 | 184,000 (−4.0%) |

shibomi only renames, so it composes with other minifiers: on zod, where terser's reprinting (not its names) is
worth 1.2 KB, running shibomi on terser's output gives 91,499. Reproduce with `node bench/run.mjs <bundle.js>...`.

## Known limits

- **Search is slow on big files** and still improving when stopped: three (660 KB minified) has not converged after
  several minutes.
- **The starting point matters**, by up to about 1% of the gzip size, and which start is best depends on the bundle.
- **Brotli.** Names chosen for gzip usually help brotli too, but not always (lodash-es got 321 B larger under brotli).
  Use `--target brotli` if you serve brotli. The per-name estimate is still DEFLATE-based and only whole-file results
  are measured with brotli, so it gains a little less, and on lodash-es it finds nothing (the input is returned).
- The per-try estimate is noisy, so whole-file size moves up and down between passes; the best pass is kept.
- No source maps yet.
- Plain JavaScript only (no JSX or TypeScript), parsed as the latest ECMAScript.
