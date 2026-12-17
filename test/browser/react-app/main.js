// A small React app that exercises state, reducers, effects, context, refs, keyed lists, controlled inputs,
// transitions and a lazily loaded chunk, written without JSX so that it needs no compile step.
import { createContext, createElement as h, lazy, StrictMode, Suspense, useContext, useEffect, useMemo, useReducer, useRef, useState, useTransition } from 'react'
import { createRoot } from 'react-dom/client'

const Theme = createContext('light')
const Details = lazy(() => import('./details.js'))

function reducer(items, action) {
  switch (action.type) {
    case 'add': return [...items, { id: items.length ? Math.max(...items.map((i) => i.id)) + 1 : 1, text: action.text, done: false }]
    case 'toggle': return items.map((i) => (i.id === action.id ? { ...i, done: !i.done } : i))
    case 'remove': return items.filter((i) => i.id !== action.id)
    case 'reverse': return [...items].reverse()
    default: return items
  }
}

function Item({ item, dispatch }) {
  const theme = useContext(Theme)
  return h('li', { className: `${theme} ${item.done ? 'done' : 'open'}`, 'data-id': item.id },
    h('span', { className: 'text' }, item.text),
    h('button', { className: 'toggle', onClick: () => dispatch({ type: 'toggle', id: item.id }) }, item.done ? 'undo' : 'done'),
    h('button', { className: 'remove', onClick: () => dispatch({ type: 'remove', id: item.id }) }, 'x'))
}

function Counter() {
  const [count, setCount] = useState(0)
  const renders = useRef(0)
  renders.current++
  useEffect(() => { document.title = `count ${count}` }, [count])
  return h('div', { id: 'counter' },
    h('button', { id: 'inc', onClick: () => setCount((c) => c + 1) }, '+'),
    h('button', { id: 'dec', onClick: () => setCount((c) => c - 1) }, '-'),
    h('output', { id: 'count' }, String(count)))
}

function App() {
  const [items, dispatch] = useReducer(reducer, [{ id: 1, text: 'first', done: false }])
  const [text, setText] = useState('')
  const [theme, setTheme] = useState('light')
  const [show, setShow] = useState(false)
  const [filter, setFilter] = useState('')
  const [isPending, startTransition] = useTransition()
  const input = useRef(null)
  const visible = useMemo(() => items.filter((i) => i.text.includes(filter)), [items, filter])
  const stats = useMemo(() => ({ total: items.length, done: items.filter((i) => i.done).length }), [items])
  return h(Theme.Provider, { value: theme },
    h(Counter),
    h('form', { id: 'add', onSubmit: (e) => { e.preventDefault(); if (text) { dispatch({ type: 'add', text }); setText(''); input.current.focus() } } },
      h('input', { id: 'text', ref: input, value: text, onChange: (e) => setText(e.target.value) }),
      h('button', { type: 'submit' }, 'add')),
    h('input', { id: 'filter', value: filter, onChange: (e) => { const v = e.target.value; startTransition(() => setFilter(v)) } }),
    h('button', { id: 'reverse', onClick: () => dispatch({ type: 'reverse' }) }, 'reverse'),
    h('button', { id: 'theme', onClick: () => setTheme((t) => (t === 'light' ? 'dark' : 'light')) }, theme),
    h('ul', { id: 'items', 'aria-busy': String(isPending) }, visible.map((item) => h(Item, { key: item.id, item, dispatch }))),
    h('p', { id: 'stats' }, `${stats.done}/${stats.total} done`),
    h('button', { id: 'details', onClick: () => setShow((s) => !s) }, show ? 'hide' : 'show'),
    show && h(Suspense, { fallback: h('p', { id: 'loading' }, 'loading') }, h(Details, { items })))
}

createRoot(document.getElementById('root')).render(h(StrictMode, null, h(App)))
