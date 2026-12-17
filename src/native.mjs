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
export async function nativeNames(bin, code, { sourceType, starts = ['input', 'frequency'], maxPasses = 12, candidates = 10, threads } = {}) {
  const dir = await mkdtemp(join(tmpdir(), 'shibomi-'))
  try {
    const input = join(dir, 'in.js'), namesFile = join(dir, 'names.json')
    await writeFile(input, code)
    const args = [input, '--names', namesFile, '--source-type', sourceType, '--starts', starts.join(','), '--passes', String(maxPasses), '--candidates', String(candidates)]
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
