import { createElement as h, useLayoutEffect, useRef, useState } from 'react'

export default function Details({ items }) {
  const ref = useRef(null)
  const [width, setWidth] = useState(-1)
  useLayoutEffect(() => { setWidth(ref.current.getBoundingClientRect().width > 0 ? 1 : 0) }, [])
  const longest = items.reduce((a, i) => (i.text.length > a.length ? i.text : a), '')
  return h('section', { id: 'detail', ref }, h('p', null, `longest: ${longest}`), h('p', null, `measured: ${width}`))
}
