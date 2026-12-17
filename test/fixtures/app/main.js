import { makeCounter, formatTotal } from './counter.js'
import { summarize } from './stats.js'
// A real dependency, by path so that Rollup needs no resolve plugin.
import { decode, encode } from '../../../node_modules/@jridgewell/sourcemap-codec/dist/sourcemap-codec.mjs'

export async function run() {
  const counterInstance = makeCounter(10)
  for (let stepIndex = 0; stepIndex < 5; stepIndex++) counterInstance.increment(stepIndex)
  const { describeHistory } = await import('./history.js')
  return [formatTotal(counterInstance.current()), describeHistory(counterInstance.history()), summarize([3, 1, 4, 1, 5, 9, 2, 6]), encode(decode('AAAA,EAAE;;AACA'))].join(' / ')
}
