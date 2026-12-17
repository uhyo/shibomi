#!/usr/bin/env node
import { readFileSync, writeFileSync } from 'node:fs'
import { parseArgs } from 'node:util'
import { rename } from '../src/index.mjs'

const help = `Usage: shibomi <input.js> [-o output.js] [options]

Renames local variables of an already-minified JavaScript file so that it compresses smaller.
Only local names change; property names, exports, imports and globals stay as they are.
The result is checked against the input with an independent scope analysis before it is written.

Options:
  -o, --output <file>     Write here (default: stdout)
  --target <gzip|brotli>  Compressor to optimize for (default: gzip)
  --level <n>             Compression level to measure with (default: gzip 6, brotli 11)
  --start <list>          Comma-separated starting points: input, frequency, terser (default: input,frequency)
  --passes <n>            Most passes per start (default: 12). The output depends only on input and options.
  --seconds <n>           Also stop each start after this many seconds (makes the output depend on machine speed)
  --candidates <n>        Names tried per variable per pass (default: 10)
  --source-type <t>       auto, module or script (default: auto; in a script, top-level names are kept)
  --no-verify             Skip the independent check (not recommended)
  --report                Print a JSON report to stderr
  -v, --verbose           Print progress to stderr
  -h, --help`

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    output: { type: 'string', short: 'o' }, target: { type: 'string', default: 'gzip' }, level: { type: 'string' },
    start: { type: 'string', default: 'input,frequency' }, passes: { type: 'string', default: '12' }, seconds: { type: 'string' },
    candidates: { type: 'string', default: '10' }, 'source-type': { type: 'string', default: 'auto' },
    'no-verify': { type: 'boolean', default: false }, report: { type: 'boolean', default: false },
    verbose: { type: 'boolean', short: 'v', default: false }, help: { type: 'boolean', short: 'h', default: false },
  },
})
if (values.help || positionals.length !== 1) { console.error(help); process.exit(values.help ? 0 : 2) }
if (!['gzip', 'brotli'].includes(values.target)) { console.error('--target must be gzip or brotli'); process.exit(2) }

const input = readFileSync(positionals[0], 'utf8')
const { code, report } = await rename(input, {
  target: values.target, level: values.level === undefined ? undefined : +values.level,
  starts: values.start.split(',').map((s) => s.trim()).filter(Boolean), maxPasses: +values.passes,
  seconds: values.seconds === undefined ? Infinity : +values.seconds, candidates: +values.candidates,
  sourceType: values['source-type'], verify: !values['no-verify'],
  onProgress: values.verbose ? (p) => console.error(`[${p.start}] pass ${p.pass}: ${p.size} B (best ${p.best}), ${p.changed} renamed, ${(p.ms / 1000).toFixed(1)}s`) : undefined,
})
if (values.output) writeFileSync(values.output, code); else process.stdout.write(code)
if (values.report) console.error(JSON.stringify(report, null, 2))
else console.error(`${values.target}: ${report.input} -> ${report.output} B (${report.output - report.input}), best start: ${report.bestStart}`)
