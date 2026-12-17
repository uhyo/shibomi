export function makeCounter(initialValue) {
  let currentValue = initialValue
  const historyEntries = []
  return {
    increment(amountToAdd) {
      const previousValue = currentValue
      currentValue += amountToAdd
      historyEntries.push({ previousValue, amountToAdd })
    },
    current: () => currentValue,
    history: () => historyEntries.slice(),
  }
}

export const formatTotal = (totalValue) => `total=${totalValue}`
