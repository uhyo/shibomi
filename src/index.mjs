import { analyze, emit, edits } from './analyze.mjs'
import { search, frequencyNames, compressedSize } from './search.mjs'
import { sameProgram } from './verify.mjs'
import { renameSourceMap, identityMap } from './sourcemap.mjs'
import { nativeNames } from './native.mjs'
import { Worker } from 'node:worker_threads'
import { availableParallelism } from 'node:os'

export { analyze, emit, edits, search, frequencyNames, compressedSize, sameProgram, renameSourceMap, identityMap }

async function terserCode(code, sourceType) {
  let terser
  try { terser = await import('terser') } catch { throw new Error('the "terser" start needs the optional dependency terser') }
  const r = await terser.minify(code, { compress: false, mangle: { toplevel: sourceType === 'module' }, module: sourceType === 'module', format: { comments: 'some' } })
  return r.code
}

/**
 * Rename local variables of `code` so that it compresses smaller.
 * options: target 'gzip'|'brotli', level, starts ['input','frequency','terser'], maxPasses, seconds (per start),
 * candidates, sourceType 'auto'|'module'|'script', verify (default true), parallel (default true), onProgress,
 * native (path of the shibomi-native executable: search in Rust; gzip only, no `seconds` or `terser` start),
 * sourceMap (true: also return `map`), inputSourceMap (the map of `code`, object or JSON string; implies sourceMap),
 * file (the `file` field of the returned map), source (the `sources` entry of the returned map when there is no
 * input map), names (skip the search and use these names, one per binding of `analyze(code)`, after checking them).
 * Returns { code, map, names, report }.
 */
export async function rename(code, options = {}) {
  const { target = 'gzip', level = target === 'brotli' ? 11 : 6, starts = ['input', 'frequency'], verify = true, onProgress } = options
  const A = analyze(code, { sourceType: options.sourceType ?? 'auto' })
  const sourceType = A.sourceType
  const report = { sourceType, bindings: A.bindings.length, fixed: A.fixedReasons, target, level, input: compressedSize(code, { target, level }), starts: [] }
  const wantMap = options.sourceMap || options.inputSourceMap != null
  const finish = (names, size, start) => {
    report.output = size; report.bestStart = start
    const out = names ? emit(A, names) : code
    const map = !wantMap ? undefined : names ? renameSourceMap(A, names, { inputMap: options.inputSourceMap, file: options.file, source: options.source })
      : options.inputSourceMap != null ? (typeof options.inputSourceMap === 'string' ? JSON.parse(options.inputSourceMap) : options.inputSourceMap)
      : identityMap(code, { sourceType, source: options.source })
    return { code: out, map, names: names ?? A.bindings.map((b) => b.name), report }
  }
  // Use the given names if they fit this file and pass the check; otherwise fall through to a search.
  const tryNames = (names, start) => {
    if (!Array.isArray(names) || names.length !== A.bindings.length) return { reason: 'names do not match the bindings' }
    if (A.bindings.some((b, i) => (b.fixed && names[i] !== b.name) || typeof names[i] !== 'string')) return { reason: 'names change a fixed binding' }
    if (A.bindings.some((b, i) => [...A.conf[i]].some((j) => names[j] === names[i]))) return { reason: 'names conflict' }
    const out = emit(A, names)
    if (verify) { let ok; try { ok = sameProgram(code, out, sourceType) } catch { ok = false } if (!ok) return { reason: 'names failed the check' } }
    const size = compressedSize(out, { target, level })
    if (size >= report.input) return { result: finish(null, report.input, 'none') }
    return { result: finish(names, size, start) }
  }
  if (options.names) {
    const r = tryNames(options.names, 'given')
    if (r.result) return r.result
    report.starts.push({ start: 'given', skipped: r.reason })
  }
  if (options.native) {
    if (target !== 'gzip') throw new Error('the native search optimizes for gzip only')
    const n = await nativeNames(options.native, code, { sourceType, starts, maxPasses: options.maxPasses, candidates: options.candidates, threads: options.threads })
    const r = tryNames(n.names, 'native')
    report.starts.push({ start: 'native', ms: n.ms, skipped: r.reason })
    if (r.result) return r.result
    throw new Error(`shibomi-native: ${r.reason}`)
  }
  // Work out every start's names first, then search the starts side by side (one thread each, unless parallel: false).
  const jobs = []
  for (const s of starts) {
    let startNames
    if (s === 'input') startNames = A.bindings.map((b) => b.name)
    else if (s === 'frequency') startNames = frequencyNames(A)
    else if (s === 'terser') {
      // Take terser's names, not its code: terser also reprints (for example it adds braces), and the output should
      // differ from the input only in names. Bindings are matched by order of appearance.
      const T = analyze(await terserCode(code, sourceType), { sourceType })
      const same = T.bindings.length === A.bindings.length && T.bindings.every((b, i) => b.refs === A.bindings[i].refs)
      if (!same) { report.starts.push({ start: s, skipped: 'could not match terser bindings' }); continue }
      startNames = A.bindings.map((b, i) => (b.fixed ? b.name : T.bindings[i].name))
      if (startNames.some((n, i) => [...A.conf[i]].some((j) => startNames[j] === n))) { report.starts.push({ start: s, skipped: 'terser names conflict' }); continue }
    } else throw new Error(`unknown start "${s}"`)
    jobs.push({ start: s, startNames })
  }
  const { onProgress: _, ...plain } = options
  const searchOpts = { ...plain, target, level }
  const runHere = (j) => search(A, j.startNames, { ...searchOpts, onPass: (p) => onProgress?.({ start: j.start, ...p }) })
  const runThread = (j) => new Promise((resolve, reject) => {
    const w = new Worker(new URL('./worker.mjs', import.meta.url), { workerData: { code, sourceType, startNames: j.startNames, options: searchOpts } })
    w.on('message', (m) => { if (m.type === 'pass') onProgress?.({ start: j.start, ...m }); else resolve(m) })
    w.on('error', reject)
  })
  const threads = options.parallel === false ? 1 : Math.min(jobs.length, availableParallelism())
  const results = new Array(jobs.length)
  if (threads <= 1) jobs.forEach((j, k) => { results[k] = runHere(j) })
  else {
    let next = 0
    await Promise.all(Array.from({ length: threads }, async () => { while (next < jobs.length) { const k = next++; results[k] = await runThread(jobs[k]) } }))
  }
  let best = { names: null, size: report.input, start: 'none' }
  jobs.forEach((j, k) => {
    const r = results[k], out = emit(A, r.names)
    let ok = true
    if (verify) { try { ok = sameProgram(code, out, sourceType) } catch { ok = false } }
    report.starts.push({ start: j.start, size: r.size, passes: r.passes, tries: r.tries, ms: r.ms, verified: verify ? ok : null })
    if (ok && r.size < best.size) best = { names: r.names, size: r.size, start: j.start }
  })
  return finish(best.names, best.size, best.start)
}
