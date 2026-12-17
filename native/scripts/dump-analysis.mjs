import { readFileSync } from 'node:fs'
import { analyze } from '../../src/analyze.mjs'
const A = analyze(readFileSync(process.argv[2], 'utf8'), { sourceType: 'module' })
const k = { plain: '', shorthand: 's', export: 'e', import: 'i' }
let t = ''
A.bindings.forEach((b, i) => { t += `${b.name} ${b.refs} ${b.fixed ?? '-'} ${[...b.ids].sort((x, y) => x.start - y.start).map((o) => o.start + k[o.kind]).join(',')} | ${[...A.conf[i]].sort((x, y) => x - y).join(',')}\n` })
process.stdout.write(t)
