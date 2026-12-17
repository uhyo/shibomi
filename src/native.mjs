// Runs the Rust search (native/, built separately) and returns its names. Writing the file, its source map and the
// independent check stay on the JS side.
import { execFile } from 'node:child_process'
import { mkdtemp, writeFile, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

/**
 * @param bin path of the shibomi-native executable
 * @returns {Promise<{ names: string[], ms: number }>}
 */
export async function nativeNames(bin, code, { target = 'gzip', sourceType, starts = ['input', 'frequency'], maxPasses = 12, candidates = 10, threads } = {}) {
  const dir = await mkdtemp(join(tmpdir(), 'shibomi-'))
  try {
    const input = join(dir, 'in.js'), namesFile = join(dir, 'names.json')
    await writeFile(input, code)
    const args = [input, '--names', namesFile, '--source-type', sourceType, '--starts', starts.join(','), '--passes', String(maxPasses), '--candidates', String(candidates), '--target', target]
    if (threads) args.push('--threads', String(threads))
    const t0 = Date.now()
    await new Promise((resolve, reject) => {
      execFile(bin, args, { maxBuffer: 64 << 20 }, (err, _stdout, stderr) => {
        if (err) reject(new Error(`shibomi-native failed: ${err.message}\n${String(stderr).slice(-2000)}`)); else resolve()
      })
    })
    return { names: JSON.parse(await readFile(namesFile, 'utf8')), ms: Date.now() - t0 }
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}

/** UTF-8 byte offset of every UTF-16 index of `code` (null when the code is ASCII: offsets are the same). */
export function byteOffsets(code) {
  if (!/[^\x00-\x7f]/.test(code)) return null
  const b = new Uint32Array(code.length + 1)
  let acc = 0
  for (let i = 0; i < code.length; i++) {
    b[i] = acc
    const c = code.charCodeAt(i)
    acc += c < 0x80 ? 1 : c < 0x800 ? 2 : c >= 0xd800 && c < 0xdc00 ? 4 : c >= 0xdc00 && c < 0xe000 ? 0 : 3
  }
  b[code.length] = acc
  return b
}

/**
 * Pick a choice for every shape site and an order for every list (see src/shape.mjs) with the Rust cost model.
 * @returns {Promise<{ choices: number[], orders: number[][], report: object, ms: number }>}
 */
export async function nativeShape(bin, code, sites, lists, { target = 'gzip', maxPasses = 6, neighbors, threads } = {}) {
  const dir = await mkdtemp(join(tmpdir(), 'shibomi-'))
  try {
    const b = byteOffsets(code)
    const bo = (i) => (b ? b[i] : i)
    const input = join(dir, 'in.js'), spec = join(dir, 'shape.json'), out = join(dir, 'choices.json')
    await writeFile(input, code)
    await writeFile(spec, JSON.stringify({
      sites: sites.map((s) => [bo(s.start), bo(s.end), s.alts]),
      lists: lists.map((l) => l.items.map((i) => [bo(i.start), bo(i.end), i.movable])),
    }))
    const args = [input, '--choices', spec, '--choices-out', out, '--passes', String(maxPasses), '--target', target]
    if (threads) args.push('--threads', String(threads))
    const env = { ...process.env }
    if (neighbors) env.SHIBOMI_NEIGHBORS = String(neighbors)
    const t0 = Date.now()
    const stderr = await new Promise((resolve, reject) => {
      execFile(bin, args, { maxBuffer: 64 << 20, env }, (err, _stdout, stderr) => {
        if (err) reject(new Error(`shibomi-native failed: ${err.message}\n${String(stderr).slice(-2000)}`)); else resolve(String(stderr))
      })
    })
    const r = JSON.parse(await readFile(out, 'utf8'))
    let report = {}
    try { report = JSON.parse(stderr) } catch {}
    return { choices: r.choices, orders: r.orders, report, ms: Date.now() - t0 }
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
