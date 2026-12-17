# shibomi

**Documentation: <https://uhyo.github.io/shibomi/>** (usage, and how it works).

**Status: experimental.** Not yet published to npm. The output is checked before it is written (see
[What it guarantees](#what-it-guarantees)), but the options and the library API may still change.

shibomi renames the local variables of an already-minified JavaScript file so that the file compresses smaller with
gzip (or brotli). It does not make the file shorter; it makes it more repetitive.

A minifier picks short names by counting uses. But a compressor does not care how long a name is so much as whether
the text around it has been seen before: `function(e,t){return e.x+t}` compresses well if the same spelling appeared
earlier. shibomi looks for those names by trying them and measuring.

On ten real bundles (riakuto, preact, lodash-es, vue, react + react-dom, zod, d3, three), shibomi run on esbuild's
minified output gave 1.5–5.3% smaller gzip than esbuild alone, and was smaller than terser's mangler on all but zod.
See [Results](#results).

## Install

```sh
npm install --save-dev shibomi
```

Node.js 22 or later. The search runs in a prebuilt Rust binary, which npm installs with shibomi as an optional
dependency for these platforms:

| OS | CPU | Package |
| --- | --- | --- |
| Linux (glibc or musl; the binary is static) | x64, arm64 | `@shibomi/linux-x64`, `@shibomi/linux-arm64` |
| macOS | x64, arm64 | `@shibomi/darwin-x64`, `@shibomi/darwin-arm64` |
| Windows | x64, arm64 | `@shibomi/win32-x64`, `@shibomi/win32-arm64` |

Elsewhere, or when optional dependencies are not installed (`--omit=optional`), shibomi searches in JavaScript
instead: same checks, 5–10 times slower, usually a little less saving, and no `--shape`. `SHIBOMI_NATIVE=/path/to/shibomi-native`
points it at a binary of your own; `SHIBOMI_NATIVE=0` turns the binary off.

## Usage

```sh
npx shibomi dist/bundle.min.js -o dist/bundle.shibomi.js
# gzip: 22446 -> 21391 B (-1055), best start: native; search: native
```

| Option | Default | |
| --- | --- | --- |
| `-o, --output <file>` | stdout | |
| `--target <gzip\|brotli\|both>` | `gzip` | Compressor to optimize for. Use the one your server sends. `both` makes the sum of the two smaller and never lets either one grow; use it if you serve both. |
| `--level <n>` | gzip 6, brotli 11 | Level to measure with. |
| `--start <list>` | `input,frequency` | Starting names: `input` (the names already in the file), `frequency` (most-used variable gets the shortest name), `terser` (terser's mangler; needs the optional `terser` dependency). Each start is searched and the smallest verified result wins. |
| `--passes <n>` | `6` (`12` with `--native off`) | Most passes per start. More passes usually help a little more. |
| `--seconds <n>` | none | Also stop each start after this long. Makes the output depend on machine speed. |
| `--candidates <n>` | `10` | Names tried per variable per pass. |
| `--source-type <t>` | `auto` | `module` or `script`. `auto` treats a file with no `import`/`export` as a script and keeps its top-level names. Pass `module` for ES module bundles that have no exports. |
| `--source-map` | | Write `<output>.map` and point the output's `sourceMappingURL` at it. Needs `-o`. The input's own map is read from its `sourceMappingURL` comment (a file or a `data:` URL) or from `<input>.map`, and the new map points through it to the original sources. |
| `--input-source-map <file>` | | Use this file as the input's map. |
| `--native <auto\|off\|path>` | `auto` | Where the search runs. `auto`: the prebuilt Rust binary (see [Install](#install)), or JS when there is none or when `--seconds` or the `terser` start is given, which only the JS search supports. `off`: always JS. A path: that `shibomi-native` binary. The Rust search is about 5–10 times faster and usually smaller, and has its own gzip and Brotli models (see `native/README.md`); its names are still checked by the JS verifier. |
| `--report` | | JSON report on stderr. |
| `-v` | | Progress on stderr. |

As a library:

```js
import { rename } from 'shibomi'
const { code, report } = await rename(source, { target: 'gzip', native: 'auto' })
// native: 'auto' uses the prebuilt binary when there is one; leave it out (or false) to search in JS.
// With a source map: map is an object (version 3) that points through inputSourceMap to the original sources.
const { code, map } = await rename(source, { sourceMap: true, inputSourceMap, file: 'bundle.js' })
```

## Build tool plugin (Vite, Rolldown, Rollup)

`shibomi/plugin` renames every JS chunk after the bundler has minified it, and rewrites its source map.

```js
// vite.config.js (Vite 7 or 8)
import shibomi from 'shibomi/plugin'
export default { plugins: [shibomi()] }

// rolldown.config.js / rollup.config.js: the same, in `plugins`
// (Rollup: put it after a minifier such as @rollup/plugin-terser, in `output.plugins` or `plugins`)
```

| Option | Default | |
| --- | --- | --- |
| `native` | `'auto'` | As `--native`: `'auto'`, `false` (JS), or the path of a binary. |
| `target`, `level`, `starts`, `passes`, `seconds`, `candidates` | as the CLI | |
| `include`, `exclude` | all `.js`, `.mjs`, `.cjs` | String (substring of the file name), RegExp, function or array of these. |
| `minSize` | `0` | Skip chunks smaller than this many bytes. |
| `cache` | `node_modules/.cache/shibomi` | Directory that remembers the names chosen for a chunk (keyed by its content and the options), so rebuilding an unchanged chunk takes no search. `false` turns it off. |
| `server` | `false` | Vite only: also rename the chunks of server environments (SSR, RSC). Off by default because server code is not sent over the network. |
| `log` | `true` | Print one summary line per build. |

Notes:

- It runs in `generateBundle` (last), so it sees the final minified code in all three bundlers (Rolldown and Vite 8
  minify after `renderChunk`). Chunks are renamed one at a time; with `native` each chunk uses all cores.
- **Source maps** (`build.sourcemap` / `output.sourcemap`: `true`, `'hidden'` or `'inline'`) are composed exactly:
  every mapping is moved along its line by the length changes before it, and renamed identifiers keep the original
  name from the bundler's map. Nothing is approximated, so the map is as accurate as the bundler's own.
- **File name hashes** are computed by the bundler before renaming, so a hash no longer matches the exact bytes.
  It still changes whenever the chunk's source changes, which is what caching needs, and the names other chunks import
  are not touched, so the links between chunks stay right.
- A chunk whose renaming fails is left as the bundler wrote it, with a warning.

## Shape changes (`--shape`, needs the Rust binary)

With `--shape` (plugin: `shape: true`), shibomi first rewrites a few things whose spelling does not matter, choosing
for each the spelling that compresses best, and then renames as usual. Every change keeps the meaning without knowing
anything about the project:

| Kind | Change | When |
| --- | --- | --- |
| `order` | Move function declarations within a statement list | Module top level, function bodies, strict-mode blocks. Only declarations with a name declared once in that list; other statements keep their order. Not at the top level of scripts. |
| `eq` | `a===b` ↔ `b===a` (also `==`, `!==`, `!=`) | One side is a constant, or neither side reads a property or calls anything (only local variables, constants, `undefined`). |
| `const` | `x<1` ↔ `1>x`; `x*2` ↔ `2*x` (also `&`, `\|`, `^`) | One side is a constant. |
| `chain` | Reorder the tests in `a&&b&&c` (and `\|\|`) | Each test is `!x` or a comparison of such side-effect-free values that cannot call user code (for `==`, one side `null`/`undefined` or both primitive). |
| `branch` | `a===b?x:y` ↔ `a!==b?y:x` (also `==`/`!=`) | Any `==`, `!=`, `===` or `!==` test (it still runs once, before the chosen branch). |
| `quote` | `'x'` ↔ `"x"` | Off by default: it never helped. |

`--shape-kinds order,eq` picks kinds; `--shape-passes <n>` (default 6) bounds the search. The search runs in the Rust
binary: it estimates each change with the incremental DEFLATE model, moving a function as a delete plus an insert
and re-pricing only the text whose matches it disturbs.

The shaped code is checked before renaming by an independent comparison (espree + eslint-scope): the two trees must
be the same up to the changes allowed in the table, with every name and every reference unchanged. A result that fails
the check, or is not smaller, is dropped and renaming runs on the input. The source map follows every moved piece.

The plugin's cache also remembers the shape, so an unchanged chunk takes no search.

## What it guarantees

- **Only local names change.** Property names, object keys, labels, globals, `import`/`export` names as seen from
  outside, and private `#names` are untouched. `{a}` becomes `{a:e}` and `export{a}` becomes `export{e as a}` where
  needed.
- **Left alone:** every binding a direct `eval` or a `with` statement can see; top-level bindings of scripts;
  `export const x` / `export function f` declarations.
- **With `--shape`**, also: function declarations may move within their statement list (only where they are hoisted
  anyway and nothing else moves), and the comparisons and conditions above may be written the other way round. `fn.toString()`
  of an enclosing function shows the new order.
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
   cheaper than compressing the whole file. The best-scoring name is kept. The native search (`--native`) also tries swapping names with a
   conflicting binding, which gets out of many dead ends a one-at-a-time rename cannot (see `native/README.md`).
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

### With `--shape` (2026-12-17)

Default settings (`native`, 12 passes, starts `input,frequency`), gzip level 6 and brotli 11 bytes, same esbuild inputs.
Runtime checks gave the same results as the esbuild output for all ten.

| Bundle | rename only | `--shape` + rename | gzip | brotli |
| --- | ---: | ---: | ---: | ---: |
| riakuto Counter | 11,248 | 11,244 | −4 | −2 |
| riakuto Counter SSR | 9,108 | 9,096 | −12 | −2 |
| riakuto everything | 21,245 | 21,211 | −34 | +15 |
| preact | 6,189 | 6,142 | −47 | −50 |
| lodash-es | 29,232 | 28,701 | −531 (−1.8%) | −245 |
| vue | 45,047 | 44,873 | −174 | +31 |
| react + react-dom | 66,018 | 65,466 | −552 (−0.8%) | −220 |
| zod | 92,284 | 91,440 | −844 (−0.9%) | −391 |
| d3 | 90,198 | 88,827 | −1,371 (−1.5%) | −440 |
| three | 182,598 | 182,327 | −271 | +399 |

Almost all of it comes from moving function declarations; the other kinds add 0–0.3% to gzip and often make brotli a
little larger. Shaping takes 0.5 s (preact) to 20 s (d3) on four cores. Per kind: `bench/results.md`.

### Brotli and both targets (2026-12-17)

`native`, default settings, gzip level 6 / brotli 11 bytes measured with Node, same esbuild inputs. "before" is
`--target gzip`, the default. Run times and `--shape` with each target: `bench/results.md`.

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

`--target brotli` makes brotli 0.2–1.8 points smaller than the gzip target on the seven larger bundles, at a cost of
0.7–2.5 points of gzip. On the three small riakuto bundles the two targets are within 0.3% of each other either way.
`both` sits between the two on brotli and loses 0.1–1.4% gzip against the gzip target; no size grows against esbuild.
Runtime checks gave the same results as the esbuild output (riakuto Counter needs a DOM and react + react-dom exports
nothing callable when bundled this way, so for those two only the scope check and loading were checked).

### In real builds (2026-12-17)

`native`, 12 passes, 4 cores, gzip bytes of all JS chunks. Behaviour checked by running the built app in jsdom (React app)
and against the dev server's responses (RSC); every mapping of every token checked against the bundler's own map.

| Project | Bundler | Before | After | shibomi time |
| --- | --- | ---: | ---: | ---: |
| React 19 app (220 KB minified) | Vite 7 | 69,769 | 66,540 (−4.6%) | 16.5 s |
| same | Vite 8 | 67,891 | 66,033 (−2.7%) | 16.3 s |
| same | Rollup + terser | 68,882 | 66,802 (−3.0%) | 16.3 s |
| same | Rolldown | 68,028 | 66,273 (−2.6%) | 16.2 s |
| riakuto `examples/vite-rsc`, client | Vite 8 | 24,591 | 23,918 (−2.7%) | 4.4 s |

Brotli (not searched for) also got smaller: −2.9% with Vite 7, about −1% with the others. Without `native`, the RSC
client took 34 s and saved 628 B. With the cache, a rebuild of the RSC example where no chunk changed took 2.8 s in
total, every chunk taken from the cache.

## Known limits

- **Search is slow on big files** and still improving when stopped: three (660 KB minified) has not converged after
  several minutes.
- **The starting point matters**, by up to about 1% of the gzip size, and which start is best depends on the bundle.
  Name swaps (native) lower every start's result but do not make them agree.
- **Brotli.** Names chosen for gzip usually help brotli too, but less. With `native`, `--target brotli` uses a cost
  model of Brotli itself (see `native/README.md`); without it, the per-name estimate is still DEFLATE-based and only
  whole-file results are measured with brotli. Brotli at quality 11 moves by tens of bytes on single renames for reasons
  no local model sees, so its gains are smaller than gzip's.
- **gzip numbers differ a little between zlib builds.** Node (Chromium's zlib) and the Rust binary (standard zlib) can
  give sizes 100–200 B apart on big files. Final choices are checked with Node's numbers.
- The per-try estimate is noisy, so whole-file size moves up and down between passes; the best pass is kept.
- **`--shape` gains overlap with renaming:** on its own it saves 990 B on three and 531 B on vue, after renaming 271 B
  and 174 B. Object properties and class members are never reordered (that would be observable).
- Index source maps (with `sections`) are not supported.
- Plain JavaScript only (no JSX or TypeScript), parsed as the latest ECMAScript.
- The run time grows with the bundle: a few seconds for 100 KB, tens of seconds for 600 KB (Rust, four cores). The
  plugin's cache makes rebuilds of unchanged chunks free.

## Development

```sh
npm ci
npm run build:native     # cargo build --release in native/ (needs a recent stable Rust); the tests and the CLI find it
npm test                 # JS tests; the tests of the Rust search are skipped when there is no binary
npm run test:browser     # builds two apps with and without shibomi and compares them in Chrome (CHROME_PATH to use another)
npm run smoke            # packs and installs shibomi into an empty project and runs it (JS search)
node scripts/platform-package.mjs x86_64-unknown-linux-musl <binary> <dir> && npm run smoke -- <dir>   # same, with a binary
```

CI (`.github/workflows/ci.yml`) runs all of these on Linux x64 for every pull request.

The documentation site is built from `docs/*.md` by `site/` and published to GitHub Pages by
`.github/workflows/pages.yml` (Settings → Pages → Source: GitHub Actions):

```sh
cd site && npm ci
SITE_BASE=/shibomi/ npm run build && SITE_BASE=/shibomi/ npm test   # writes site/out/ and checks its links
SITE_BASE=/shibomi/ npm run preview                                  # serves it at http://localhost:4173/shibomi/
```

### Releasing

1. Set `version` in package.json, merge, and push the tag `v<version>`.
2. `.github/workflows/release.yml` builds `shibomi-native` on each platform's own runner (Windows arm64 is
   cross-compiled and not run), runs the tests and the smoke test with each binary, makes the six platform packages
   (`scripts/platform-package.mjs`), adds them to shibomi's `optionalDependencies` at the same version
   (`scripts/release-prepare.mjs`, which also checks that the tag matches), and publishes the platform packages, then
   shibomi. A version that npm already has is skipped.
3. Publishing uses npm's trusted publishing, so each of the seven packages has to name this repository, `release.yml`
   and the environment `npm` in its settings on npmjs.com. npm lets a package name a trusted publisher only once it
   exists, so the first version is published by hand: run the workflow by hand (Actions → Release → Run workflow),
   which does everything but publish, and `npm publish --access public` each tarball of its `tarballs` artifact,
   the platform packages first.

## License

MIT. See [LICENSE](LICENSE).
