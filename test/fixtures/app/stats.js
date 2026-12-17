// Enough local variables that the minifier's own names are not already the best ones.
export function summarize(values) {
  const sortedValues = [...values].sort((left, right) => left - right)
  const valueCount = sortedValues.length
  let runningSum = 0
  for (const currentItem of sortedValues) runningSum += currentItem
  const meanValue = runningSum / valueCount
  let squaredDistance = 0
  for (const currentItem of sortedValues) squaredDistance += (currentItem - meanValue) * (currentItem - meanValue)
  const middleIndex = Math.floor(valueCount / 2)
  const medianValue = valueCount % 2 ? sortedValues[middleIndex] : (sortedValues[middleIndex - 1] + sortedValues[middleIndex]) / 2
  const histogram = new Map()
  for (const currentItem of sortedValues) histogram.set(currentItem, (histogram.get(currentItem) ?? 0) + 1)
  let modeValue = sortedValues[0], modeCount = 0
  for (const [bucketValue, bucketCount] of histogram) if (bucketCount > modeCount) { modeValue = bucketValue; modeCount = bucketCount }
  const formatNumber = (numberValue) => (Math.round(numberValue * 100) / 100).toString()
  return `n=${valueCount} mean=${formatNumber(meanValue)} median=${formatNumber(medianValue)} mode=${modeValue} sd=${formatNumber(Math.sqrt(squaredDistance / valueCount))}`
}
