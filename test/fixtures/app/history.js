import { formatTotal } from './counter.js'

export function describeHistory(historyEntries) {
  const describedEntries = historyEntries.map(({ previousValue, amountToAdd }) => `${previousValue}+${amountToAdd}`)
  const runningTotal = historyEntries.reduce((accumulatedValue, { amountToAdd }) => accumulatedValue + amountToAdd, 0)
  return `${describedEntries.join(',')} (${formatTotal(runningTotal)})`
}
