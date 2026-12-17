// How much of terser's gain over the input is naming, and how much is reprinting? (needs terser)
import { readFileSync } from 'node:fs'
import { gzipSync } from 'node:zlib'
import { minify } from 'terser'
import { analyze, emit } from '../src/index.mjs'
for (const f of process.argv.slice(2)) {
  const code = readFileSync(f, 'utf8'); const t = (await minify(code, { compress: false, mangle: { toplevel: true }, module: true, format: { comments: 'some' } })).code
  const A = analyze(code, { sourceType: 'module' }), T = analyze(t, { sourceType: 'module' })
  const names = A.bindings.map((b, i) => T.bindings[i].name)
  console.log(f.split('/').pop(), 'input', gzipSync(code).length, 'terser output', gzipSync(t).length, 'input with terser names', gzipSync(emit(A, names)).length)
}
