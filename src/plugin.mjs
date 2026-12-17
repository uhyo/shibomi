// Build plugin for Vite, Rollup and Rolldown. It renames the local variables of every JavaScript chunk after the
// bundler has minified it, and carries the chunk's source map through.
//
// It runs in generateBundle, the first hook that sees minified code in every bundler (Rolldown, and so Vite 8,
// minifies after the renderChunk hooks), and rewrites each chunk's code and its source map itself. Doing it there
// also keeps the map exact: the bundler's own way of joining maps finds segments by approximate search, which moves
// positions when the two maps do not have segments at the same columns.
//
// File name hashes were computed before renaming. They still change whenever the chunk's input changes, because the
// output depends only on the input and the options; and renaming never changes what a chunk exports or imports, so
// a browser that mixes chunks renamed by different shibomi versions still runs correctly.
import { createHash } from 'node:crypto'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { rename } from './index.mjs'
import { resolveNative } from './binary.mjs'

const CACHE_VERSION = 3
const sourceTypeOf = (format) => (format === 'es' || format === 'esm' || format === 'module' ? 'module' : 'script')

const matches = (pattern, name) => pattern === undefined ? true
  : Array.isArray(pattern) ? pattern.some((p) => matches(p, name))
  : typeof pattern === 'function' ? !!pattern(name)
  : pattern instanceof RegExp ? pattern.test(name)
  : name === pattern

/**
 * @param {object} [options]
 * @param {'gzip'|'brotli'|'both'} [options.target] compressor to optimize for (default gzip; both: smaller in total, larger for neither)
 * @param {number} [options.level]
 * @param {string[]} [options.starts] default ['input', 'frequency']
 * @param {number} [options.passes] most passes per start (default 6; 12 with native: false)
 * @param {number} [options.seconds] also stop each start after this long (makes builds depend on machine speed)
 * @param {number} [options.candidates]
 * @param {string|'auto'|false} [options.native] where the search runs (default 'auto': the prebuilt Rust binary
 *   installed with shibomi, else JS; false: JS; or the path of a shibomi-native executable). Rust is much faster.
 * @param {boolean|string[]} [options.shape] before renaming, reorder function declarations and respell some
 *   expressions to compress smaller (true: the default kinds; or a list of kinds). Needs the Rust binary.
 * @param {number} [options.shapePasses]
 * @param {string|RegExp|Function|Array} [options.include] chunk file names to rename (default: all .js/.mjs/.cjs)
 * @param {string|RegExp|Function|Array} [options.exclude]
 * @param {number} [options.minSize] skip chunks smaller than this many bytes (default 0)
 * @param {string|false} [options.cache] directory for remembered names (default node_modules/.cache/shibomi); false
 *   turns it off. A chunk whose code and options are unchanged reuses its names, after the usual check.
 * @param {boolean} [options.server] Vite only: also rename server builds (SSR, Server Components). Default false:
 *   Vite does not minify them and their size rarely matters.
 * @param {boolean} [options.log] print a summary after the build (default true)
 */
export default function shibomi(options = {}) {
  const { include, exclude, minSize = 0, log = true } = options
  const cacheDir = options.cache === false ? null : resolve(options.cache ?? join('node_modules', '.cache', 'shibomi'))
  const renameOptions = {
    target: options.target ?? 'gzip', level: options.level, starts: options.starts, maxPasses: options.passes,
    seconds: options.seconds, candidates: options.candidates,
    native: resolveNative(options.native ?? 'auto', { seconds: options.seconds, starts: options.starts }),
    shape: options.shape || undefined, shapePasses: options.shapePasses,
  }
  for (const k of Object.keys(renameOptions)) if (renameOptions[k] === undefined) delete renameOptions[k]
  const optionKey = JSON.stringify({ v: CACHE_VERSION, ...renameOptions, native: !!renameOptions.native })

  // One chunk at a time: each search already uses several threads.
  let queue = Promise.resolve()
  const serial = (f) => { const p = queue.then(f, f); queue = p.catch(() => {}); return p }
  let stats

  const wanted = (fileName, code) => /\.(m|c)?js$/.test(fileName) && matches(include, fileName) && !(exclude !== undefined && matches(exclude, fileName)) && code.length >= minSize

  async function run(ctx, fileName, code, sourceType, inputSourceMap, wantMap) {
    return serial(async () => {
      const t0 = Date.now()
      const key = createHash('sha256').update(optionKey).update('\0').update(sourceType).update('\0').update(code).digest('hex')
      const file = cacheDir && join(cacheDir, key + '.json')
      let cached
      if (file) { try { cached = JSON.parse(await readFile(file, 'utf8')) } catch {} }
      const names = cached?.names, shapeChoices = cached?.shape
      let result
      try {
        result = await rename(code, { ...renameOptions, sourceType, names, shapeChoices, sourceMap: wantMap, inputSourceMap, file: fileName.split('/').pop(), source: fileName.split('/').pop() })
      } catch (e) {
        ctx.warn(`shibomi: left ${fileName} unchanged: ${e.message}`)
        return null
      }
      const hit = names && result.report.starts.length === 0 && (!renameOptions.shape || result.report.shape?.given)
      if (file && !hit) { try { await mkdir(cacheDir, { recursive: true }); await writeFile(file, JSON.stringify({ names: result.names, shape: result.shape })) } catch {} }
      stats.chunks++; if (hit) stats.cached++
      stats.input += result.report.input; stats.output += result.report.output; stats.ms += Date.now() - t0
      return result
    })
  }

  function summary(env) {
    if (!log || !stats?.chunks) return
    const d = stats.output - stats.input
    console.log(`shibomi${env ? ` (${env})` : ''}: ${stats.chunks} chunk${stats.chunks === 1 ? '' : 's'}, ${renameOptions.target === 'both' ? 'gzip+brotli' : renameOptions.target} ${stats.input} -> ${stats.output} B (${d <= 0 ? '' : '+'}${d}, ${(100 * d / stats.input).toFixed(1)}%), ${(stats.ms / 1000).toFixed(1)}s${stats.cached ? `, ${stats.cached} from cache` : ''}`)
    stats.chunks = 0
  }

  return {
    name: 'shibomi',
    apply: 'build',
    // Vite 6 and later: only the browser's build unless asked.
    applyToEnvironment: (env) => !!options.server || env.config?.consumer !== 'server',
    renderStart() { stats = { chunks: 0, cached: 0, input: 0, output: 0, ms: 0 } },
    generateBundle: {
      order: 'post',
      async handler(outputOptions, bundle) {
        const sourceType = sourceTypeOf(outputOptions.format)
        for (const chunk of Object.values(bundle)) {
          if (chunk.type !== 'chunk' || !wanted(chunk.fileName, chunk.code)) continue
          const mapAsset = chunk.sourcemapFileName && bundle[chunk.sourcemapFileName]
          // An inline map is a data: URL at the end of the code.
          const inline = /\/\/# sourceMappingURL=data:application\/json;(?:charset=utf-8;)?base64,([A-Za-z0-9+/=]+)\s*$/.exec(chunk.code)
          const inputMap = chunk.map ? JSON.parse(chunk.map.toString()) : inline ? JSON.parse(Buffer.from(inline[1], 'base64').toString('utf8')) : undefined
          const r = await run(this, chunk.fileName, chunk.code, sourceType, inputMap, !!inputMap)
          if (!r || r.code === chunk.code) continue
          let code = r.code
          if (r.map) {
            const json = JSON.stringify(r.map)
            if (inline) code = code.slice(0, code.length - inline[0].length) + `//# sourceMappingURL=data:application/json;charset=utf-8;base64,${Buffer.from(json).toString('base64')}\n`
            if (mapAsset?.type === 'asset') mapAsset.source = json
            if (chunk.map) {
              const m = r.map
              chunk.map = { ...m, toString: () => json, toUrl: () => 'data:application/json;charset=utf-8;base64,' + Buffer.from(json).toString('base64') }
            }
          }
          chunk.code = code
        }
      },
    },
    // Once the files are written, both paths have finished.
    writeBundle() { summary(this.environment?.name) },
  }
}

export { shibomi }
