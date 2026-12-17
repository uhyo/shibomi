// node bench/run.mjs <file.js>... [--target brotli] : runs shibomi with all three starts and prints one JSON line per file
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs'
import { basename } from 'node:path'
import { rename } from '../src/index.mjs'
const args = process.argv.slice(2)
const opt = (k, d) => { const i = args.indexOf(k); return i >= 0 ? args.splice(i, 2)[1] : d }
const target = opt('--target', 'gzip'), seconds = +opt('--seconds', 'Infinity'), maxPasses = +opt('--passes', '12'), tag = opt('--tag', 'default')
mkdirSync('/tmp/shibomi-out', { recursive: true })
for (const f of args) {
  const t = Date.now()
  const { code, report } = await rename(readFileSync(f, 'utf8'), { target, seconds, maxPasses, sourceType: 'module', starts: ['input', 'frequency', 'terser'] })
  writeFileSync(`/tmp/shibomi-out/${basename(f, '.js')}.${target}.${tag}.js`, code)
  console.log(JSON.stringify({ file: basename(f), target, tag, input: report.input, output: report.output, best: report.bestStart, secs: ((Date.now() - t) / 1000) | 0,
    starts: Object.fromEntries(report.starts.map((s) => [s.start, [s.size, s.passes, (s.ms / 1000) | 0, s.verified]])) }))
}
