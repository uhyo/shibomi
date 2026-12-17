// Shape transforms: places in a minified file where the same program can be written another way with the same
// number of characters, for example `a===1` as `1===a`. findSites lists them; applySites writes one choice per site.
// Every alternative here must mean exactly the same as the text it replaces; src/verify.mjs checks that again with
// its own analysis and its own copy of the rules below.
import { parse } from '@babel/parser'
import _traverse from '@babel/traverse'
const traverse = _traverse.default ?? _traverse

export const SHAPE_KINDS = ['order', 'eq', 'const', 'chain', 'branch', 'quote']

const EQ = new Set(['==', '!=', '===', '!=='])
const NEG = { '==': '!=', '!=': '==', '===': '!==', '!==': '===' }
const REL_FLIP = { '<': '>', '>': '<', '<=': '>=', '>=': '<=' }
const ARITH = new Set(['*', '&', '|', '^'])
// Operators of the same precedence level: a left operand at that level would need parentheses on the right.
const LEVEL = { '==': 'eq', '!=': 'eq', '===': 'eq', '!==': 'eq', '<': 'rel', '>': 'rel', '<=': 'rel', '>=': 'rel', in: 'rel', instanceof: 'rel',
  '*': 'mul', '/': 'mul', '%': 'mul', '&': '&', '|': '|', '^': '^' }

const paren = (n) => !!n.extra?.parenthesized

const WORD = /[\p{ID_Continue}$\u200c\u200d\\]/u
// Two characters that would read as one token, or start a comment, when written next to each other.
const joins = (x, y) => (WORD.test(x) && WORD.test(y)) || (x === y && (x === '+' || x === '-')) || (x === '/' && (y === '/' || y === '*'))

/** A value with no side effects whose evaluation cannot throw and cannot be changed by other code. */
export function isConst(n) {
  switch (n.type) {
    case 'NumericLiteral': case 'StringLiteral': case 'BooleanLiteral': case 'NullLiteral': case 'BigIntLiteral': return true
    case 'TemplateLiteral': return n.expressions.length === 0
    case 'UnaryExpression': return ['!', '-', '+', '~', 'void', 'typeof'].includes(n.operator) && isConst(n.argument)
    default: return false
  }
}

const SAFE_GLOBALS = new Set(['undefined', 'NaN', 'Infinity'])

/** Reading `name` at `path` has no side effects and cannot throw (no TDZ, no missing global). */
function plainRead(path, name, { typeofOk = false } = {}) {
  const b = path.scope.getBinding(name)
  if (!b) return SAFE_GLOBALS.has(name) || typeofOk
  if (b.kind === 'var' || b.kind === 'hoisted') return true
  // a parameter read from another parameter's default value can be in its TDZ
  if (b.kind === 'param') { const body = b.scope.block.body; return !!body && path.node.start >= body.start && path.node.end <= body.end }
  if (b.kind === 'local') return b.path.isFunctionExpression()
  if (b.kind === 'let' && b.path.isCatchClause()) return true
  return false
}

/** No side effects, cannot throw, and no coercion of objects (so no user code runs). `path` is the node's path. */
export function isPure(path) {
  const n = path.node
  if (isConst(n)) return true
  if (n.type === 'Identifier') return plainRead(path, n.name)
  if (n.type === 'UnaryExpression') {
    if (n.operator === 'typeof' && n.argument.type === 'Identifier') return plainRead(path.get('argument'), n.argument.name, { typeofOk: true })
    if (n.operator === '!' || n.operator === 'void' || n.operator === 'typeof') return isPure(path.get('argument'))
  }
  return false
}

/** A boolean-valued test with no side effects: `a===b` / `a!==b` of pure sides, `==` / `!=` of pure sides that
 * cannot coerce an object (one side null or undefined, or both sides primitive), `!x`. */
function isPureBool(path) {
  const n = path.node
  if (n.type === 'UnaryExpression' && n.operator === '!') return isPure(path.get('argument'))
  if (n.type !== 'BinaryExpression' || !EQ.has(n.operator)) return false
  const l = path.get('left'), r = path.get('right')
  if (!isPure(l) || !isPure(r)) return false
  if (n.operator.length === 3) return true
  return isNullish(l) || isNullish(r) || (isPrimitive(l.node) && isPrimitive(r.node))
}
const isNullish = (p) => { const x = p.node; return x.type === 'NullLiteral' || (x.type === 'UnaryExpression' && x.operator === 'void') ||
  (x.type === 'Identifier' && x.name === 'undefined' && !p.scope.getBinding('undefined')) }
const isPrimitive = (x) => isConst(x) || (x.type === 'UnaryExpression' && ['typeof', '!', 'void'].includes(x.operator))

// Position of operator `op` after `from`, skipping closing parentheses and spaces.
function findOp(code, from, op) {
  let p = from
  while (p < code.length && (code[p] === ')' || code[p] === ' ' || code[p] === '\n')) p++
  return code.startsWith(op, p) ? p : -1
}

// The two operand texts of a binary/logical expression (with their parentheses) and the operator position.
function split(code, node) {
  const p = findOp(code, node.left.end, node.operator)
  if (p < 0 || p + node.operator.length > node.right.start) return null
  return { left: code.slice(node.start, p), op: node.operator, right: code.slice(p + node.operator.length, node.end), opPos: p }
}

/** Ways to write a binary expression with its operands swapped, or [] (eq / const kinds). */
function swaps(code, path, kinds) {
  const n = path.node
  if (n.type !== 'BinaryExpression') return []
  const s = split(code, n)
  if (!s) return []
  const l = path.get('left'), r = path.get('right')
  // the left operand goes to the right: without parentheses it must bind tighter than the operator
  if (!paren(n.left) && n.left.type === 'BinaryExpression' && LEVEL[n.left.operator] === LEVEL[n.operator]) return []
  if (!paren(n.left) && (n.left.type === 'LogicalExpression' || n.left.type === 'ConditionalExpression' || n.left.type === 'AssignmentExpression')) return []
  const c = isConst(l.node) || isConst(r.node)
  if (EQ.has(n.operator) && kinds.has('eq') && (c || (isPure(l) && isPure(r)))) return [s.right + n.operator + s.left]
  if (!kinds.has('const') || !c) return []
  if (REL_FLIP[n.operator]) return [s.right + REL_FLIP[n.operator] + s.left]
  if (ARITH.has(n.operator)) return [s.right + n.operator + s.left]
  return []
}

function permutations(xs, cap) {
  const out = []
  const rec = (cur, rest) => {
    if (out.length >= cap) return
    if (!rest.length) { out.push(cur); return }
    for (let i = 0; i < rest.length; i++) rec([...cur, rest[i]], [...rest.slice(0, i), ...rest.slice(i + 1)])
  }
  rec([], xs)
  return out
}

// Every combination of one variant per slot, at most `cap`, the first being all variants 0.
function product(slots, cap) {
  let out = [[]]
  for (const v of slots) {
    const next = []
    for (const a of out) for (const x of v) { if (next.length >= cap) break; next.push([...a, x]) }
    out = next
  }
  return out
}

const CAP = 64

/**
 * @returns sites: [{ start, end, kind, alts: [string] }] sorted by start, not overlapping; every alternative has the
 * length of code.slice(start, end) and means the same.
 */
export function findSites(code, { sourceType = 'module', kinds = SHAPE_KINDS } = {}) {
  kinds = new Set(kinds)
  const ast = parse(code, { sourceType, errorRecovery: false })
  const sites = []
  const add = (start, end, kind, alts) => {
    const orig = code.slice(start, end)
    // an alternative must not run into its neighbours: `return--r>0` cannot become `return0<--r`
    const before = code[start - 1] ?? ' ', after = code[end] ?? ' '
    alts = [...new Set(alts)].filter((a) => a !== orig && a.length === orig.length && !joins(before, a[0]) && !joins(a[a.length - 1], after))
    if (alts.length) sites.push({ start, end, kind, alts })
  }
  const inWith = (path) => !!path.findParent((p) => p.isWithStatement())
  // operand variants (the text itself, then its swapped forms) for an operand of a chain or a test
  const variants = (path) => {
    const n = path.node, own = code.slice(n.start, n.end)
    if (paren(n)) return [own]
    return [own, ...swaps(code, path, kinds)]
  }
  traverse(ast, {
    BinaryExpression(path) {
      if (inWith(path)) return
      const n = path.node
      // a test inside a chain or a branch is a choice of that site
      if (n.__inChain) return
      const p = path.parent
      if (!paren(n) && kinds.has('branch') && p.type === 'ConditionalExpression' && p.test === n && EQ.has(n.operator)) return
      const alts = swaps(code, path, kinds)
      if (alts.length) add(n.start, n.end, EQ.has(n.operator) ? 'eq' : 'const', alts)
    },
    LogicalExpression(path) {
      if (!kinds.has('chain') || inWith(path)) return
      const n = path.node, op = n.operator
      if (op === '??') return
      if (path.parent.type === 'LogicalExpression' && path.parent.operator === op && path.parent.left === n && !paren(n)) return // not the top
      // flatten the left-leaning chain
      const ops = []
      let cur = path
      while (cur.node.type === 'LogicalExpression' && cur.node.operator === op && (cur === path || !paren(cur.node))) { ops.unshift(cur.get('right')); cur = cur.get('left') }
      ops.unshift(cur)
      if (ops.length < 2) return
      // spans: operand i is [starts[i], ends[i])
      const starts = [n.start], ends = []
      for (let i = 0; i + 1 < ops.length; i++) {
        const q = findOp(code, ops[i].node.end, op)
        if (q < 0 || q + 2 > ops[i + 1].node.start) return
        ends.push(q); starts.push(q + 2)
      }
      ends.push(n.end)
      // the ops' own extents must match their spans (parentheses included)
      const pure = ops.map((o) => isPureBool(o))
      for (let i = 0; i < ops.length;) {
        if (!pure[i]) { i++; continue }
        let j = i
        while (j + 1 < ops.length && pure[j + 1]) j++
        if (j > i) {
          const run = []
          for (let k = i; k <= j; k++) {
            const text = code.slice(starts[k], ends[k])
            const inner = ops[k].node
            const v = paren(inner) || text !== code.slice(inner.start, inner.end) ? [text] : variants(ops[k])
            run.push(v)
            inner.__inChain = true
          }
          const idx = run.map((_, k) => k)
          const perms = permutations(idx, 24)
          const alts = []
          for (const perm of perms) for (const combo of product(perm.map((k) => run[k]), CAP)) { alts.push(combo.join(op)); if (alts.length >= 256) break }
          add(starts[i], ends[j], 'chain', alts)
        }
        i = j + 1
      }
    },
    ConditionalExpression(path) {
      if (!kinds.has('branch') || inWith(path)) return
      const n = path.node, t = n.test
      if (paren(t) || t.type !== 'BinaryExpression' || !EQ.has(t.operator)) return
      if (path.findParent((p) => p.isForStatement() && p.node.init && p.node.init.start <= n.start && n.end <= p.node.init.end)) return
      const q = findOp(code, t.end, '?')
      if (q < 0) return
      const c = findOp(code, n.consequent.end, ':')
      if (c < 0 || c > n.alternate.start) return
      const cons = code.slice(q + 1, c), alt = code.slice(c + 1, n.end)
      const ts = split(code, t)
      if (!ts) return
      const alts = [ts.left + NEG[t.operator] + ts.right + '?' + alt + ':' + cons]
      if (kinds.has('eq') && swaps(code, path.get('test'), kinds).length) {
        alts.push(ts.right + t.operator + ts.left + '?' + cons + ':' + alt)
        alts.push(ts.right + NEG[t.operator] + ts.left + '?' + alt + ':' + cons)
      }
      add(n.start, n.end, 'branch', alts)
    },
    'StringLiteral|DirectiveLiteral'(path) {
      if (!kinds.has('quote')) return
      const n = path.node, raw = code.slice(n.start, n.end)
      const q = raw[0]
      if ((q !== '"' && q !== "'") || raw[raw.length - 1] !== q) return
      const other = q === '"' ? "'" : '"'
      if (raw.slice(1, -1).includes(other)) return
      add(n.start, n.end, 'quote', [other + raw.slice(1, -1) + other])
    },
  })
  // Keep sites that do not overlap: inner (shorter) sites first.
  sites.sort((a, b) => (a.end - a.start) - (b.end - b.start) || a.start - b.start)
  const kept = []
  const taken = [] // sorted intervals
  const overlaps = (s) => {
    let lo = 0, hi = taken.length
    while (lo < hi) { const m = (lo + hi) >> 1; if (taken[m].end <= s.start) lo = m + 1; else hi = m }
    return lo < taken.length && taken[lo].start < s.end
  }
  for (const s of sites) {
    if (overlaps(s)) continue
    kept.push(s)
    let lo = 0, hi = taken.length
    while (lo < hi) { const m = (lo + hi) >> 1; if (taken[m].start < s.start) lo = m + 1; else hi = m }
    taken.splice(lo, 0, s)
  }
  kept.sort((a, b) => a.start - b.start)
  return kept
}

// A statement that ends with `;` or `}` of its own, so that any statement may follow it without changing its meaning.
function terminated(code, n) {
  switch (n.type) {
    case 'FunctionDeclaration': case 'ClassDeclaration': case 'BlockStatement': case 'TryStatement': case 'SwitchStatement':
    case 'EmptyStatement': return true
    case 'IfStatement': return terminated(code, n.alternate ?? n.consequent)
    case 'ForStatement': case 'ForInStatement': case 'ForOfStatement': case 'WhileStatement': case 'WithStatement':
    case 'LabeledStatement': return terminated(code, n.body)
    case 'ExportNamedDeclaration': case 'ExportDefaultDeclaration':
      return n.declaration && /^(FunctionDeclaration|ClassDeclaration|VariableDeclaration)$/.test(n.declaration.type) ? terminated(code, n.declaration) : code[n.end - 1] === ';'
    default: return code[n.end - 1] === ';'
  }
}

/**
 * Statement lists whose function declarations may be put in any order: the body of a module, of a function, or of
 * a block in strict code. Function declarations are created when the list's scope is entered, before anything in it
 * runs, so where they stand in the list does not matter. Not moved: functions whose name is declared twice in the
 * list (the last one wins), lists in a script's top level (the global object's properties would be created in
 * another order), blocks in sloppy code (Annex B makes a block function's position matter), lists where a statement
 * that relies on automatic semicolon insertion would get a new neighbour.
 * @returns lists: [{ start, end, items: [{ start, end, movable }] }], items consecutive and covering the list.
 */
export function findLists(code, { sourceType = 'module' } = {}) {
  const ast = parse(code, { sourceType, errorRecovery: false })
  const lists = []
  traverse(ast, {
    'Program|BlockStatement'(path) {
      const n = path.node, body = n.body
      if (n.type === 'Program' && sourceType !== 'module') return
      if (n.type === 'BlockStatement') {
        const fnBody = path.parentPath.isFunction() && path.parent.body === n
        const strict = sourceType === 'module' || path.isInStrictMode?.() || !!path.findParent((p) => p.isClass())
        if (!fnBody && !strict) return
        if (path.findParent((p) => p.isWithStatement())) return
      }
      const fns = body.filter((x) => x.type === 'FunctionDeclaration')
      if (fns.length < 2) return
      const count = new Map()
      for (const f of fns) count.set(f.id.name, (count.get(f.id.name) ?? 0) + 1)
      const movable = body.map((x) => x.type === 'FunctionDeclaration' && count.get(x.id.name) === 1)
      if (movable.filter(Boolean).length < 2) return
      if (body.some((x, k) => k < body.length - 1 && !terminated(code, x))) return
      const items = body.map((x, k) => ({ start: x.start, end: k + 1 < body.length ? body[k + 1].start : x.end, movable: movable[k] }))
      lists.push({ start: items[0].start, end: items[items.length - 1].end, items })
    },
  })
  return lists
}

/** Write the shape: choices[i] at site i (0: as is, k: alts[k-1]) and orders[j] (item indices) for list j.
 * Returns { code, segments }; segments map output ranges back to input ranges: [outStart, inStart, length]. */
export function applyShape(code, sites, lists = [], choices = [], orders = []) {
  // nesting tree of lists, items and sites
  const nodes = []
  lists.forEach((l, li) => {
    nodes.push({ type: 0, start: l.start, end: l.end, li, kids: [] })
    l.items.forEach((it, k) => nodes.push({ type: 1, start: it.start, end: it.end, li, k, kids: [] }))
  })
  sites.forEach((st, si) => nodes.push({ type: 2, start: st.start, end: st.end, si, kids: [] }))
  nodes.sort((a, b) => a.start - b.start || (b.end - b.start) - (a.end - a.start) || a.type - b.type)
  const root = { type: -1, start: 0, end: code.length, kids: [] }
  const stack = [root]
  const itemNode = lists.map((l) => new Array(l.items.length))
  for (const n of nodes) {
    while (stack[stack.length - 1].end <= n.start && stack.length > 1) stack.pop()
    let top = stack[stack.length - 1]
    while (stack.length > 1 && !(top.start <= n.start && n.end <= top.end)) { stack.pop(); top = stack[stack.length - 1] }
    if (n.type === 1) itemNode[n.li][n.k] = n
    else top.kids.push(n)
    stack.push(n)
  }
  let out = ''
  const segments = []
  const copy = (from, to) => { if (to > from) { segments.push([out.length, from, to - from]); out += code.slice(from, to) } }
  const emitKids = (s, e, kids) => { let p = s; for (const k of kids) { copy(p, k.start); emit(k); p = k.end } copy(p, e) }
  const emit = (n) => {
    if (n.type === 0) {
      const ord = orders[n.li] ?? lists[n.li].items.map((_, k) => k)
      for (const k of ord) { const it = itemNode[n.li][k]; emitKids(it.start, it.end, it.kids) }
    } else if (n.type === 2) {
      const st = sites[n.si], k = choices[n.si] ?? 0
      if (k === 0) copy(st.start, st.end)
      else { segments.push(...pieceSegments(code, st, st.alts[k - 1], out.length)); out += st.alts[k - 1] }
    }
  }
  emitKids(0, code.length, root.kids)
  return { code: out, segments }
}

/** Write choice[i] (0: as is, k: alts[k-1]) at every site. */
export function applySites(code, sites, choices) {
  return applyShape(code, sites, [], choices, [])
}

// Map the pieces of an alternative back to where they came from in the original site text: maximal runs of
// characters found in the site text, longest first. Good enough for source maps (operands move as whole runs).
function pieceSegments(code, s, alt, outStart) {
  const orig = code.slice(s.start, s.end)
  const segs = []
  let i = 0
  while (i < alt.length) {
    // longest prefix of alt[i..] that occurs in orig
    let best = 0, at = -1
    for (let len = alt.length - i; len > 0 && len > best; len--) {
      const j = orig.indexOf(alt.slice(i, i + len))
      if (j >= 0) { best = len; at = j; break }
    }
    if (at < 0) { i++; continue }
    segs.push([outStart + i, s.start + at, best])
    i += best
  }
  return segs
}
