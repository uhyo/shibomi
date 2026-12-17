# shibomi

shibomi makes your JavaScript bundle compress smaller, usually by 2 to 6% of its gzip size, on top of what your
minifier already did. Add one plugin to your Vite, Rolldown or Rollup config and build as usual. The price is build
time: shibomi searches for its result, which takes seconds for a small app and up to about a minute for a large one.

It works by giving the local variables of the minified code new names, chosen so that the compressor finds more
repeated text. Nothing else in the code changes, and every result is checked by an independent analysis before it is
written. If you want to know how, read [How it works](how-it-works.md).

## Quick start

Install it as a development dependency (Node.js 22 or later):

```sh
npm install --save-dev shibomi
```

Add the plugin. In Vite (7 or 8):

```js
// vite.config.js
import { defineConfig } from 'vite'
import shibomi from 'shibomi/plugin'

export default defineConfig({
  plugins: [shibomi()],
})
```

Build as usual. At the end of the build, shibomi prints one line with what it saved and how long it took:

```text
shibomi (client): 2 chunks, gzip 69107 -> 67352 B (-1755, -2.5%), 20.2s
```

That is all. The dev server is not affected: shibomi runs only in production builds.

## What it costs: build time

shibomi does not apply a fixed set of rules. For each variable it tries several names and estimates the compressed
size of each, pass after pass, so it takes much longer than a minifier. With the default options, on four cores:

| Bundle (esbuild, minified) | Size | shibomi time | gzip before | gzip after |
| --- | ---: | ---: | ---: | ---: |
| preact | 16 KB | 1 s | 6,417 | 6,133 (−4.4%) |
| lodash-es | 82 KB | 11 s | 30,419 | 29,113 (−4.3%) |
| vue | 124 KB | 11 s | 48,230 | 44,636 (−7.5%) |
| react + react-dom | 223 KB | 16 s | 69,046 | 65,513 (−5.1%) |
| d3 | 283 KB | 24 s | 95,747 | 88,649 (−7.4%) |
| zod | 458 KB | 13 s | 94,971 | 91,908 (−3.2%) |
| three | 749 KB | 30 s | 191,712 | 181,356 (−5.4%) |

The time depends on how many variables the code has more than on its size, and it grows on fewer cores. Three things
keep it bearable:

- **The cache.** shibomi remembers the names it chose for each chunk in `node_modules/.cache/shibomi`, keyed by the
  chunk's exact content and the options. A chunk that did not change since the last build takes no search: a React
  app whose first build took 21 s rebuilt in under 2 s. In CI, keep that directory between runs (for example with
  `actions/cache`) to get the same there.
- **Only production builds.** `vite dev` and other development servers are not slowed down.
- **You choose what to process.** `include`, `exclude` and `minSize` skip chunks (see [Plugin options](#plugin-options));
  `passes` stops the search earlier.

## What you get

The table above shows what shibomi saves after esbuild's minifier. shibomi's result is never larger than its input:
if it finds nothing better, the code comes out unchanged. In whole application builds (a React 19 app, all
JavaScript chunks, gzip bytes):

| Bundler | Without | With shibomi |
| --- | ---: | ---: |
| Vite 7 | 69,769 | 66,540 (−4.6%) |
| Vite 8 | 67,891 | 66,033 (−2.7%) |
| Rollup + terser | 68,882 | 66,802 (−3.0%) |
| Rolldown | 68,028 | 66,273 (−2.6%) |

How much it saves depends on the code and on what your minifier already did; terser, for example, already picks
somewhat better names than esbuild. More numbers, including Brotli and the optional `shape` step, are in
[bench/results.md](../bench/results.md).

## Setting up your bundler

The plugin runs at the very end of the build, after the bundler has minified each chunk, so where you put it among
your other plugins does not matter. Your bundler still has to minify; shibomi only renames.

### Vite

```js
// vite.config.js (Vite 7 or 8)
import { defineConfig } from 'vite'
import shibomi from 'shibomi/plugin'

export default defineConfig({
  plugins: [shibomi()],
})
```

Only the code sent to browsers is renamed. Server builds (SSR, React Server Components) are skipped, because Vite does
not minify them and their size rarely matters; pass `server: true` to rename them too.

### Rolldown

```js
// rolldown.config.js
import { defineConfig } from 'rolldown'
import shibomi from 'shibomi/plugin'

export default defineConfig({
  input: 'src/main.js',
  output: { dir: 'dist', minify: true },
  plugins: [shibomi()],
})
```

### Rollup

Rollup does not minify by itself, so add a minifier such as `@rollup/plugin-terser`. shibomi can go in `plugins` or in
`output.plugins`:

```js
// rollup.config.js
import { nodeResolve } from '@rollup/plugin-node-resolve'
import terser from '@rollup/plugin-terser'
import shibomi from 'shibomi/plugin'

export default {
  input: 'src/main.js',
  output: { dir: 'dist', format: 'es' },
  plugins: [nodeResolve(), terser(), shibomi()],
}
```

### Other bundlers

For webpack, esbuild or anything else, run the [command line](#command-line) on the built files after the build.

## Gzip or Brotli

shibomi optimizes for the compressor you tell it about, `gzip` by default. Pick the one your server or CDN actually
sends:

```js
shibomi({ target: 'brotli' })
```

| `target` | What it makes smaller |
| --- | --- |
| `'gzip'` (default) | gzip. Brotli usually gets smaller too, but less. |
| `'brotli'` | Brotli (quality 11), by 2–5% on larger bundles. gzip gets smaller too, but less than with `'gzip'`. |
| `'both'` | The sum of the two, and neither gets larger than without shibomi. For servers that send either one. |

`'brotli'` and `'both'` take longer than `'gzip'`: up to about 2.5 and 3 times as long on large bundles (react +
react-dom: 19 s, 33 s and 48 s).

## Plugin options

All options are optional.

| Option | Default | |
| --- | --- | --- |
| `target` | `'gzip'` | `'gzip'`, `'brotli'` or `'both'`. See [Gzip or Brotli](#gzip-or-brotli). |
| `level` | gzip 6, Brotli 11 | The compression level to measure with. Set it if your server compresses at another level. |
| `passes` | `6` (`12` with `native: false`) | Most passes of the search. Fewer passes are faster and usually save a little less. |
| `seconds` | none | Also stop each start of the search after this many seconds. The output then depends on the machine's speed, so builds stop being reproducible, and the search runs in JavaScript, which is much slower per pass. Prefer `passes`. |
| `include` | every `.js`, `.mjs` and `.cjs` chunk | Which chunks to rename: a file name (the whole name, as in the bundle, such as `'assets/index-B3x9.js'`), a RegExp, a function that takes the file name, or an array of these. |
| `exclude` | none | Chunks to skip, in the same forms. |
| `minSize` | `0` | Skip chunks smaller than this many bytes. |
| `cache` | `'node_modules/.cache/shibomi'` | Where to remember chosen names. `false` turns the cache off. |
| `server` | `false` | Vite only: also rename server builds (SSR, Server Components). |
| `shape` | `false` | Before renaming, also reorder function declarations and respell some comparisons where that compresses better. See [the shape step](how-it-works.md#the-shape-step-optional). Saves up to another 1.5% of gzip on some bundles, takes longer, and can make Brotli a little larger. |
| `shapePasses` | `6` | Most passes of the shape search. |
| `native` | `'auto'` | Where the search runs: `'auto'` uses the prebuilt binary (see [Platforms](#platforms)), `false` always searches in JavaScript, or the path of a `shibomi-native` binary. |
| `starts` | `['input', 'frequency']` | Starting names for the search: `'input'`, `'frequency'`, `'terser'` (JavaScript search only). The smallest result wins. |
| `candidates` | `10` | Names tried per variable per pass. |
| `log` | `true` | Print the summary line after each build. |

Changing `passes`, `candidates` or `starts` can move the result a little either way: the search lands on a slightly
different place when it looks differently. More passes save more on average, not on every file.

### Source maps and file names

- **Source maps** (`build.sourcemap`, `output.sourcemap`: `true`, `'hidden'` or `'inline'`) are rewritten exactly:
  every mapping moves by the length changes before it, and each renamed variable keeps its original name from your
  bundler's map. Stack traces and debuggers show your own names, as before.
- **File name hashes** (`index-B3x9.js`) are computed by the bundler before shibomi renames, so a hash no longer
  matches the exact bytes of its file. It still changes whenever the chunk's source changes, which is what caching
  needs. What chunks export to and import from each other is never renamed, so they keep working together.
- A chunk that cannot be renamed (for example, because the check fails) is left as the bundler wrote it, with a
  warning in the build output. The build does not fail.

## Command line

The command line renames one file that is already minified, for any bundler or none:

```sh
npx shibomi dist/bundle.min.js -o dist/bundle.min.js
# gzip: 69054 -> 66008 B (-3046), best start: native; search: native
```

| Option | Default | |
| --- | --- | --- |
| `-o, --output <file>` | stdout | Where to write. It may be the input file itself. |
| `--target <gzip\|brotli\|both>` | `gzip` | As the plugin's `target`. |
| `--level <n>` | gzip 6, Brotli 11 | As the plugin's `level`. |
| `--passes <n>` | `6` (`12` with `--native off`) | As the plugin's `passes`. |
| `--seconds <n>` | none | As the plugin's `seconds`. |
| `--shape` | | As the plugin's `shape: true`. `--shape-kinds` and `--shape-passes` tune it. |
| `--source-type <t>` | `auto` | `module` or `script`. `auto` treats a file with no `import` or `export` as a script, whose top-level names are global and are kept. Pass `module` for an ES module that happens to have neither. |
| `--source-map` | | Write `<output>.map` too. The input's map is found from its `sourceMappingURL` comment or `<input>.map`, and the new map points through it to your original sources. Needs `-o`. |
| `--input-source-map <file>` | | Read the input's map from this file. |
| `--start <list>` | `input,frequency` | As the plugin's `starts`, comma-separated. |
| `--candidates <n>` | `10` | As the plugin's `candidates`. |
| `--native <auto\|off\|path>` | `auto` | As the plugin's `native`. |
| `--report` | | Print a JSON report to stderr. |
| `-v` | | Print the progress of each pass to stderr. |

## Library

```js
import { rename } from 'shibomi'

const { code, report } = await rename(minifiedCode, { target: 'gzip', native: 'auto' })

// With a source map: the result's map points through inputSourceMap to the original sources.
const { code: out, map } = await rename(minifiedCode, { sourceMap: true, inputSourceMap, file: 'bundle.js' })
```

The options are those of the plugin that are not about chunks (`target`, `level`, `starts`, `seconds`, `candidates`,
`native`, `shape`, `shapePasses`), with `maxPasses` in place of `passes`, plus `sourceType` (`'auto'`, `'module'` or
`'script'`). Leave `native` out to search in JavaScript.

## Is it safe?

shibomi changes only names that nothing outside the code can see, and it checks every result before writing it:

- **Only local variables are renamed.** Property names, object keys, globals, labels, private `#names`, and the names
  a module imports and exports are untouched. Variables that a direct `eval` or a `with` statement could reach are
  left alone, and so are the top-level names of scripts.
- **Every result is checked.** A second analysis, written independently of the one that renames, compares the result
  with the input: the two must be the same program except for variable names, and every use of a variable must still
  point to the same variable. A result that fails the check is thrown away.
- **Never larger.** The whole file is compressed after every pass, and the smallest version wins, starting with the
  input itself.
- **Reproducible.** With the same input and options (and without `seconds`), the output is the same, byte for byte.

As with any minifier, code that reads its own source text (`fn.toString()`) or function names (`fn.name`) can see the
new names.

## Platforms

The search runs in a native binary, which npm installs with shibomi as an optional dependency:

| OS | CPU |
| --- | --- |
| Linux (glibc or musl) | x64, arm64 |
| macOS | x64, arm64 |
| Windows | x64, arm64 |

Elsewhere, or when optional dependencies are skipped (`npm install --omit=optional`), shibomi searches in JavaScript
instead. That is 5 to 10 times slower and usually saves a little less, and `shape` is not available. The command line
ends its summary with `search: native` or `search: js`, so you can see which one ran.

## Troubleshooting

**The build got much slower.** Expected on the first build; see [What it costs](#what-it-costs-build-time). Later
builds reuse the cache for unchanged chunks. If the first build is too slow, lower `passes`, or skip large chunks that
change rarely with `exclude`.

**Vite 8 or Rolldown prints `[PLUGIN_TIMINGS]` and names shibomi.** The bundler points out that most of the build
time went into one plugin. That is shibomi's search, as expected; the note is harmless.

**It saved nothing on a chunk.** Some code is already named about as well as it can be, and very small chunks have
little to gain. The chunk is then written unchanged.

**A warning says a chunk was left unchanged.** shibomi could not rename it safely, for example because the check
failed. Your build is still correct. Please [open an issue](https://github.com/uhyo/shibomi/issues) with the chunk if
you can.
