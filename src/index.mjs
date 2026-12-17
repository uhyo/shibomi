import { analyze, emit } from './analyze.mjs'
import { search, frequencyNames, compressedSize } from './search.mjs'
import { sameProgram } from './verify.mjs'
import { Worker } from 'node:worker_threads'
import { availableParallelism } from 'node:os'

export { analyze, emit, search, frequencyNames, compressedSize, sameProgram }

async function terserCode(code, sourceType) {
  let terser
  try { terser = await import('terser') } catch { throw new Error('the "terser" start needs the optional dependency terser') }
  const r = await terser.minify(code, { compress: false, mangle: { toplevel: sourceType === 'module' }, module: sourceType === 'module', format: { comments: 'some' } })
  return r.code
}

/**
 * Rename local variables of `code` so that it compresses smaller.
 * options: target 'gzip'|'brotli', level, starts ['input','frequency','terser'], maxPasses, seconds (per start),
 * candidates, sourceType 'auto'|'module'|'script', verify (default true), parallel (default true), onProgress
 */
export async function rename(code, options = {}) {
  const { target = 'gzip', level = target === 'brotli' ? 11 : 6, starts = ['input', 'frequency'], verify = true, onProgress } = options
  const A = analyze(code, { sourceType: options.sourceType ?? 'auto' })
  const sourceType = A.sourceType
  const report = { sourceType, bindings: A.bindings.length, fixed: A.fixedReasons, target, level, input: compressedSize(code, { target, level }), starts: [] }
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
  let best = { code, size: report.input, start: 'none' }
  jobs.forEach((j, k) => {
    const r = results[k], out = emit(A, r.names)
    let ok = true
    if (verify) { try { ok = sameProgram(code, out, sourceType) } catch { ok = false } }
    report.starts.push({ start: j.start, size: r.size, passes: r.passes, tries: r.tries, ms: r.ms, verified: verify ? ok : null })
    if (ok && r.size < best.size) best = { code: out, size: r.size, start: j.start }
  })
  report.output = best.size; report.bestStart = best.start
  return { code: best.code, report }
}
