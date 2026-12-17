// Runs one start's search in its own thread. The analysis is repeated here (it is cheap and deterministic, so the
// binding numbering matches the main thread's).
import { parentPort, workerData } from 'node:worker_threads'
import { analyze } from './analyze.mjs'
import { search } from './search.mjs'
const { code, sourceType, startNames, options } = workerData
const A = analyze(code, { sourceType })
const r = search(A, startNames, { ...options, onPass: (p) => parentPort.postMessage({ type: 'pass', ...p }) })
parentPort.postMessage({ type: 'done', ...r })
