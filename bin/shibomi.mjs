#!/usr/bin/env node
import { readFileSync, writeFileSync, existsSync } from 'node:fs'
import { parseArgs } from 'node:util'
import { basename, dirname, resolve } from 'node:path'
import { rename } from '../src/index.mjs'

const help = `Usage: shibomi <input.js> [-o output.js] [options]

Renames local variables of an already-minified JavaScript file so that it compresses smaller.
Only local names change; property names, exports, imports and globals stay as they are (and, with --shape,
the order of function declarations and the spelling of some expressions).
The result is checked against the input with an independent scope analysis before it is written.

Options:
  -o, --output <file>     Write here (default: stdout)
  --target <t>            Compressor to optimize for: gzip, brotli, or both (smaller in total and larger for
                          neither, measured at gzip 6 and Brotli 11) (default: gzip)
  --level <n>             Compression level to measure with, for gzip or brotli (default: gzip 6, brotli 11)
  --start <list>          Comma-separated starting points: input, frequency, terser (default: input,frequency)
  --passes <n>            Most passes per start (default: 6; 12 with --native off). The output depends only on input and options.
  --seconds <n>           Also stop each start after this many seconds (makes the output depend on machine speed)
  --candidates <n>        Names tried per variable per pass (default: 10)
  --source-type <t>       auto, module or script (default: auto; in a script, top-level names are kept)
  --source-map            Write <output>.map and point the output's sourceMappingURL comment at it (needs -o).
                          The input's map is read from its sourceMappingURL comment (a file or a data: URL) or
                          <input>.map; without one, the map points into the input file itself.
  --input-source-map <f>  Read the input's map from this file instead
  --native <path|auto|off>
                          Where the search runs: auto uses the prebuilt Rust binary installed with shibomi (or a
                          local build in native/target/release) and falls back to JS when there is none or when
                          --seconds or the terser start is given; off always searches in JS; a path names a
                          shibomi-native binary (default: auto)
  --shape                 Before renaming, write the code in another shape that compresses smaller: reorder
                          function declarations and pick among same-length spellings of comparisons, conditions
                          and && / || chains. Checked separately. Needs the Rust binary.
  --shape-kinds <list>    Which shape changes (default: order,eq,const,chain,branch; also: quote)
  --shape-passes <n>      Most passes of the shape search (default: 6)
  --no-verify             Skip the independent check (not recommended)
  --report                Print a JSON report to stderr
  -v, --verbose           Print progress to stderr
  -h, --help`

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    output: { type: 'string', short: 'o' }, target: { type: 'string', default: 'gzip' }, level: { type: 'string' },
    start: { type: 'string', default: 'input,frequency' }, passes: { type: 'string' }, seconds: { type: 'string' },
    candidates: { type: 'string', default: '10' }, 'source-type': { type: 'string', default: 'auto' },
    'no-verify': { type: 'boolean', default: false }, 'source-map': { type: 'boolean', default: false },
    'input-source-map': { type: 'string' }, native: { type: 'string', default: 'auto' }, report: { type: 'boolean', default: false },
    shape: { type: 'boolean', default: false }, 'shape-kinds': { type: 'string' }, 'shape-passes': { type: 'string' },
    verbose: { type: 'boolean', short: 'v', default: false }, help: { type: 'boolean', short: 'h', default: false },
  },
})
if (values.help || positionals.length !== 1) { console.error(help); process.exit(values.help ? 0 : 2) }
if (!['gzip', 'brotli', 'both'].includes(values.target)) { console.error('--target must be gzip, brotli or both'); process.exit(2) }

if (values['source-map'] && !values.output) { console.error('--source-map needs -o'); process.exit(2) }
if ((values.shape || values['shape-kinds']) && values.native === 'off') { console.error('--shape needs the Rust binary (not --native off)'); process.exit(2) }

const inputFile = positionals[0]
const input = readFileSync(inputFile, 'utf8')
// The last sourceMappingURL comment of the file, if it is the last thing in it.
const urlComment = /\/\/[#@] sourceMappingURL=([^\s'"]+)\s*$/.exec(input)
let inputMap
if (values['input-source-map']) inputMap = readFileSync(values['input-source-map'], 'utf8')
else if (values['source-map']) {
  const url = urlComment?.[1]
  if (url?.startsWith('data:')) {
    const comma = url.indexOf(',')
    inputMap = /;base64$/.test(url.slice(0, comma)) ? Buffer.from(url.slice(comma + 1), 'base64').toString('utf8') : decodeURIComponent(url.slice(comma + 1))
  } else if (url && existsSync(resolve(dirname(inputFile), url))) inputMap = readFileSync(resolve(dirname(inputFile), url), 'utf8')
  else if (existsSync(inputFile + '.map')) inputMap = readFileSync(inputFile + '.map', 'utf8')
}
if (urlComment && !values['source-map']) console.error('note: the input has a sourceMappingURL comment, which the output keeps; pass --source-map to write a map for the output')

const result = await rename(input, {
  target: values.target, level: values.level === undefined ? undefined : +values.level,
  starts: values.start.split(',').map((s) => s.trim()).filter(Boolean), maxPasses: values.passes === undefined ? undefined : +values.passes,
  seconds: values.seconds === undefined ? Infinity : +values.seconds, candidates: +values.candidates,
  sourceType: values['source-type'], verify: !values['no-verify'], native: values.native,
  shape: values['shape-kinds'] ? values['shape-kinds'].split(',').map((s) => s.trim()).filter(Boolean) : values.shape,
  shapePasses: values['shape-passes'] === undefined ? undefined : +values['shape-passes'],
  sourceMap: values['source-map'], inputSourceMap: inputMap,
  file: values.output && basename(values.output), source: basename(inputFile),
  onProgress: values.verbose ? (p) => console.error(`[${p.start}] pass ${p.pass}: ${p.size} B (best ${p.best}), ${p.changed} renamed, ${(p.ms / 1000).toFixed(1)}s`) : undefined,
})
const { report } = result
let { code } = result
if (values['source-map']) {
  const mapName = basename(values.output) + '.map'
  // The comment is after the last token, so changing it moves no mapped position.
  code = urlComment ? code.slice(0, code.length - urlComment[0].length) + `//# sourceMappingURL=${mapName}\n` : code + (code.endsWith('\n') ? '' : '\n') + `//# sourceMappingURL=${mapName}\n`
  writeFileSync(values.output + '.map', JSON.stringify(result.map))
}
if (values.output) writeFileSync(values.output, code); else process.stdout.write(code)
if (values.report) console.error(JSON.stringify(report, null, 2))
else console.error(`${Object.keys(report.inputSizes).map((k) => `${k}: ${report.inputSizes[k]} -> ${report.outputSizes[k]} B (${report.outputSizes[k] - report.inputSizes[k]})`).join(', ')}, best start: ${report.bestStart}` +
  (report.shape ? `; shape ${report.shape.output - report.shape.input} B${report.shape.kept ? ` (kept as is: ${report.shape.kept})` : ''}` : '') + `; search: ${report.engine}`)
