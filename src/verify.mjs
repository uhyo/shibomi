// Independent check (espree + eslint-scope, not Babel): two programs are the same except for the names of local
// variables. Every AST node is compared by type and literal value; every identifier that is a variable is compared
// by which variable it is (numbered by first appearance); every other identifier (property keys, labels, globals,
// import/export names) is compared by its text.
import * as espree from 'espree'
import * as eslintScope from 'eslint-scope'

export function signature(code, sourceType) {
  const ast = espree.parse(code, { ecmaVersion: 'latest', sourceType, range: true })
  const sm = eslintScope.analyze(ast, { ecmaVersion: 2026, sourceType })
  const varOf = new Map()
  let vid = 0
  for (const s of sm.scopes) for (const v of s.variables) {
    const id = vid++
    for (const d of v.identifiers) varOf.set(d, id)
    for (const r of v.references) varOf.set(r.identifier, id)
  }
  const canon = new Map(), out = []
  const walk = (n) => {
    if (Array.isArray(n)) { out.push('['); for (const c of n) walk(c); out.push(']'); return }
    if (!n || typeof n !== 'object' || typeof n.type !== 'string') { out.push(n === null ? 'null' : typeof n); return }
    out.push(n.type)
    if (n.type === 'Identifier') {
      if (varOf.has(n)) { const v = varOf.get(n); if (!canon.has(v)) canon.set(v, canon.size); out.push('#' + canon.get(v)) }
      else out.push('N:' + n.name)
      return
    }
    if (n.type === 'Literal') { out.push('L:' + (n.regex ? '/' + n.regex.pattern + '/' + n.regex.flags : typeof n.value === 'bigint' ? n.bigint + 'n' : JSON.stringify(n.value))); return }
    if (n.type === 'TemplateElement') { out.push('T:' + n.value.raw); return }
    if (n.type === 'PrivateIdentifier') { out.push('P:' + n.name); return }
    // Outside names and property keys are text, even where the parser shares one node between both sides.
    const text = (x) => 'N:' + (x.type === 'Identifier' ? x.name : JSON.stringify(x.value))
    // `export function f` / `export const {a}`: the declared names are also the names seen from outside.
    if (n.type === 'ExportNamedDeclaration' && n.declaration) out.push('exports', ...declaredNames(n.declaration).map((x) => 'N:' + x))
    if (n.type === 'ExportSpecifier') { out.push('local'); walk(n.local); out.push('exported', text(n.exported)); return }
    if (n.type === 'ImportSpecifier') { out.push('imported', text(n.imported), 'local'); walk(n.local); return }
    if ((n.type === 'Property' || n.type === 'MethodDefinition' || n.type === 'PropertyDefinition') && !n.computed && n.key.type === 'Identifier') {
      out.push('key', text(n.key))
      for (const k of Object.keys(n)) {
        if (/^(type|start|end|loc|range|parent|shorthand|raw|key)$/.test(k)) continue
        const v = n[k]; if (v && typeof v === 'object') { out.push(k); walk(v) } else out.push(k + '=' + String(v))
      }
      return
    }
    for (const k of Object.keys(n)) {
      if (k === 'type' || k === 'start' || k === 'end' || k === 'loc' || k === 'range' || k === 'parent' || k === 'shorthand' || k === 'raw') continue
      const v = n[k]
      if (v && typeof v === 'object') { out.push(k); walk(v) } else out.push(k + '=' + String(v))
    }
  }
  walk(ast)
  return out.join(' ')
}

function declaredNames(d) {
  if (d.type === 'FunctionDeclaration' || d.type === 'ClassDeclaration') return d.id ? [d.id.name] : []
  const out = []
  const pat = (p) => {
    if (!p) return
    if (p.type === 'Identifier') out.push(p.name)
    else if (p.type === 'ObjectPattern') for (const q of p.properties) pat(q.type === 'RestElement' ? q.argument : q.value)
    else if (p.type === 'ArrayPattern') for (const q of p.elements) pat(q)
    else if (p.type === 'RestElement') pat(p.argument)
    else if (p.type === 'AssignmentPattern') pat(p.left)
  }
  if (d.type === 'VariableDeclaration') for (const v of d.declarations) pat(v.id)
  return out
}

/** Throws a SyntaxError if either side does not parse. */
export function sameProgram(a, b, sourceType) {
  return signature(a, sourceType) === signature(b, sourceType)
}

// ---------------------------------------------------------------------------------------------------------------
// Shape check (espree + eslint-scope, not Babel, and none of src/shape.mjs): `b` is `a` with some of these changes
// and no others. Each rule below is this file's own statement of when the change keeps the meaning.
// - `x==y` / `!=` / `===` / `!==` written `y==x`, when one side is a constant or both sides are safe reads;
// - `x<y` written `y>x` (and `<=` / `>=`), `x*y` written `y*x` (and `&` `|` `^`), when one side is a constant;
// - in a chain `p||q||r` (or `&&`), neighbouring operands that are safe yes/no tests in any order;
// - `t?x:y` written `t'?y:x` where t' is the negation of the test `t` (`===` / `!==`, `==` / `!=`);
// - function declarations moved within the body of a module, of a function, or of a block in strict code, when no
//   other function declaration in that body has the same name.
// Every other node, name and value must be equal, and every name must resolve to the same declaration.

const EQ_OPS = new Set(['==', '!=', '===', '!=='])
const NEGATE = { '==': '!=', '!=': '==', '===': '!==', '!==': '===' }
const FLIP = { '<': '>', '>': '<', '<=': '>=', '>=': '<=' }
const COMMUTE = new Set(['*', '&', '|', '^'])
const SKIP = /^(type|start|end|loc|range|parent|shorthand|raw)$/

function scopeInfo(ast, sourceType) {
  const sm = eslintScope.analyze(ast, { ecmaVersion: 2026, sourceType })
  const varOf = new Map()
  for (const s of sm.scopes) {
    for (const v of s.variables) for (const d of v.identifiers) varOf.set(d, v)
    for (const r of s.references) varOf.set(r.identifier, r.resolved ?? { global: r.identifier.name })
  }
  varOf.declared = sm.globalScope.set // a script's top-level declarations, which references leave unresolved
  return varOf
}

const within = (n, outer) => outer && outer.range[0] <= n.range[0] && n.range[1] <= outer.range[1]

/** A constant: a literal (not a regular expression) or one of `! - + ~ void typeof` applied to a constant. */
function constant(n) {
  if (n.type === 'Literal') return !n.regex
  if (n.type === 'TemplateLiteral') return n.expressions.length === 0
  if (n.type === 'UnaryExpression') return ['!', '-', '+', '~', 'void', 'typeof'].includes(n.operator) && constant(n.argument)
  return false
}

export function sameShape(a, b, sourceType) {
  const parse = (c) => espree.parse(c, { ecmaVersion: 'latest', sourceType, range: true })
  const A = parse(a), B = parse(b)
  const varA = scopeInfo(A, sourceType), varB = scopeInfo(B, sourceType)
  // Reading the identifier has no effect and cannot throw: a var, a function's name, a catch parameter, a parameter
  // read from the function's body (not from another parameter's default), or the globals undefined / NaN / Infinity.
  const safeRead = (id) => {
    const v = varA.get(id)
    if (!v) return false
    if (v.global !== undefined) {
      // a script's top-level var or function is a property of the global object that cannot be deleted
      const d = varA.declared.get(v.global)
      return d ? !!d.defs.length && d.defs.every((x) => x.type === 'FunctionName' || (x.type === 'Variable' && x.parent.kind === 'var'))
        : ['undefined', 'NaN', 'Infinity'].includes(v.global)
    }
    if (!v.defs.length) return false
    return v.defs.every((d) => d.type === 'FunctionName' || d.type === 'CatchClause' ||
      (d.type === 'Variable' && d.parent.kind === 'var') || (d.type === 'Parameter' && within(id, d.node.body)))
  }
  const safe = (n) => constant(n) || (n.type === 'Identifier' && safeRead(n)) ||
    (n.type === 'UnaryExpression' && (n.operator === '!' || n.operator === 'void' || n.operator === 'typeof') && safe(n.argument)) ||
    (n.type === 'UnaryExpression' && n.operator === 'typeof' && n.argument.type === 'Identifier' && (safeRead(n.argument) || varA.get(n.argument)?.global !== undefined))
  const nullish = (n) => (n.type === 'Literal' && n.value === null && !n.regex) || (n.type === 'UnaryExpression' && n.operator === 'void') ||
    (n.type === 'Identifier' && n.name === 'undefined' && varA.get(n)?.global === 'undefined' && !varA.declared.get('undefined'))
  const primitive = (n) => constant(n) || (n.type === 'UnaryExpression' && ['typeof', '!', 'void'].includes(n.operator))
  // A test whose value is true or false and whose evaluation has no effect and runs no user code.
  const safeTest = (n) => {
    if (n.type === 'UnaryExpression' && n.operator === '!') return safe(n.argument)
    if (n.type !== 'BinaryExpression' || !EQ_OPS.has(n.operator) || !safe(n.left) || !safe(n.right)) return false
    return n.operator.length === 3 || nullish(n.left) || nullish(n.right) || (primitive(n.left) && primitive(n.right))
  }
  const swappable = (n) => constant(n.left) || constant(n.right) || (safe(n.left) && safe(n.right))

  // variables of a and b, paired one to one; undone when a tried alternative fails
  const ab = new Map(), ba = new Map(), log = []
  const mark = () => log.length
  const undo = (m) => { while (log.length > m) { const [x, y] = log.pop(); ab.delete(x); ba.delete(y) } }
  const pair = (x, y) => {
    if (ab.has(x) || ba.has(y)) return ab.get(x) === y && ba.get(y) === x
    ab.set(x, y); ba.set(y, x); log.push([x, y]); return true
  }
  const attempt = (f) => { const m = mark(); if (f()) return true; undo(m); return false }

  const ident = (x, y) => {
    if (x.name !== y.name) return false
    const vx = varA.get(x), vy = varB.get(y)
    if (!vx || !vy) return !vx && !vy
    if (vx.global !== undefined || vy.global !== undefined) return vx.global === vy.global
    return pair(vx, vy)
  }
  const literal = (n) => n.regex ? '/' + n.regex.pattern + '/' + n.regex.flags : typeof n.value === 'bigint' ? n.bigint + 'n' : JSON.stringify(n.value)
  const keyText = (x) => x.type === 'Identifier' ? 'I' + x.name : 'S' + JSON.stringify(x.value)

  const flat = (n, op) => n.type === 'LogicalExpression' && n.operator === op ? [...flat(n.left, op), ...flat(n.right, op)] : [n]

  const fnBody = (n, parent) => parent && /^(FunctionDeclaration|FunctionExpression|ArrowFunctionExpression)$/.test(parent.type) && parent.body === n
  const strictBody = (n) => n.body.length && n.body[0].type === 'ExpressionStatement' && n.body[0].directive === 'use strict'

  // statement lists where function declarations may move
  const list = (xs, ys, ctx) => {
    if (xs.length !== ys.length) return false
    const names = new Map()
    for (const s of xs) if (s.type === 'FunctionDeclaration') names.set(s.id.name, (names.get(s.id.name) ?? 0) + 1)
    const movable = (s) => s.type === 'FunctionDeclaration' && names.get(s.id.name) === 1
    const fixedA = xs.filter((s) => !movable(s)), movA = xs.filter(movable)
    const used = new Set()
    const byName = new Map()
    ys.forEach((s, k) => { if (s.type === 'FunctionDeclaration' && names.get(s.id.name) === 1 && !byName.has(s.id.name)) byName.set(s.id.name, k) })
    for (const f of movA) {
      const k = byName.get(f.id.name)
      if (k === undefined || used.has(k) || !node(f, ys[k], ctx)) return false
      used.add(k)
    }
    const fixedB = ys.filter((_, k) => !used.has(k))
    return fixedA.every((s, k) => node(s, fixedB[k], ctx))
  }

  const node = (x, y, ctx) => {
    if (x === y) return true
    if (!x || !y || typeof x !== 'object' || typeof y !== 'object') return x === y
    if (x.type !== y.type) return false
    switch (x.type) {
      case 'Identifier': return ident(x, y)
      case 'Literal': return literal(x) === literal(y)
      case 'TemplateElement': return x.value.raw === y.value.raw && x.tail === y.tail
      case 'PrivateIdentifier': return x.name === y.name
      case 'WithStatement': return fields(x, y, { ...ctx, inWith: true })
      case 'Program': {
        const c = { strict: sourceType === 'module' || strictBody(x), inWith: false }
        return sourceType === 'module' ? list(x.body, y.body, c) && x.sourceType === y.sourceType : fields(x, y, c)
      }
      case 'BlockStatement': {
        if (ctx.inWith || !(ctx.fnBody || ctx.strict)) return fields(x, y, ctx)
        return list(x.body, y.body, { ...ctx, fnBody: false })
      }
      case 'ClassBody': return fields(x, y, { ...ctx, strict: true })
      case 'FunctionDeclaration': case 'FunctionExpression': case 'ArrowFunctionExpression': {
        const strict = ctx.strict || (x.body.type === 'BlockStatement' && strictBody(x.body))
        for (const k of ['id', 'params']) if (!node(x[k], y[k], { ...ctx, strict, fnBody: false })) return false
        for (const k of ['async', 'generator', 'expression']) if (x[k] !== y[k]) return false
        return node(x.body, y.body, { ...ctx, strict, fnBody: x.body.type === 'BlockStatement' })
      }
      case 'BinaryExpression': {
        if (x.operator === y.operator && attempt(() => node(x.left, y.left, ctx) && node(x.right, y.right, ctx))) return true
        if (ctx.inWith) return false
        const swapped = () => node(x.left, y.right, ctx) && node(x.right, y.left, ctx)
        if (EQ_OPS.has(x.operator) && x.operator === y.operator && swappable(x)) return attempt(swapped)
        if (FLIP[x.operator] === y.operator && (constant(x.left) || constant(x.right))) return attempt(swapped)
        if (COMMUTE.has(x.operator) && x.operator === y.operator && (constant(x.left) || constant(x.right))) return attempt(swapped)
        return false
      }
      case 'LogicalExpression': {
        if (x.operator !== y.operator) return false
        if (x.operator === '??' || ctx.inWith) return fields(x, y, ctx)
        const xs = flat(x, x.operator), ys = flat(y, y.operator)
        if (xs.length !== ys.length) return false
        const ok = xs.map(safeTest)
        for (let i = 0; i < xs.length;) {
          if (!ok[i]) { if (!node(xs[i], ys[i], ctx)) return false; i++; continue }
          let j = i
          while (j + 1 < xs.length && ok[j + 1]) j++
          // xs[i..j] may be in any order in ys[i..j]
          const free = new Set()
          for (let k = i; k <= j; k++) free.add(k)
          const match = (k) => {
            if (k > j) return true
            for (const q of [...free]) {
              free.delete(q)
              if (attempt(() => node(xs[k], ys[q], ctx) && match(k + 1))) return true
              free.add(q)
            }
            return false
          }
          if (!match(i)) return false
          i = j + 1
        }
        return true
      }
      case 'ConditionalExpression': {
        if (attempt(() => fields(x, y, ctx))) return true
        if (ctx.inWith) return false
        const t = x.test, u = y.test
        if (t.type !== 'BinaryExpression' || u.type !== 'BinaryExpression' || NEGATE[t.operator] !== u.operator) return false
        const tests = () => attempt(() => node(t.left, u.left, ctx) && node(t.right, u.right, ctx)) ||
          (swappable(t) && attempt(() => node(t.left, u.right, ctx) && node(t.right, u.left, ctx)))
        return attempt(() => tests() && node(x.consequent, y.alternate, ctx) && node(x.alternate, y.consequent, ctx))
      }
      case 'ExportSpecifier': return node(x.local, y.local, ctx) && keyText(x.exported) === keyText(y.exported)
      case 'ImportSpecifier': return keyText(x.imported) === keyText(y.imported) && node(x.local, y.local, ctx)
      case 'Property': case 'MethodDefinition': case 'PropertyDefinition':
        if (!x.computed && x.key.type === 'Identifier') {
          if (y.computed || y.key.type !== 'Identifier' || x.key.name !== y.key.name) return false
          return fields(x, y, ctx, 'key')
        }
        return fields(x, y, ctx)
      case 'MemberExpression':
        if (!x.computed) return !y.computed && x.property.name === y.property.name && x.optional === y.optional && node(x.object, y.object, ctx)
        return fields(x, y, ctx)
      default: return fields(x, y, ctx)
    }
  }
  const fields = (x, y, ctx, skip) => {
    for (const k of Object.keys(x)) {
      if (SKIP.test(k) || k === skip) continue
      const p = x[k], q = y[k]
      if (Array.isArray(p)) {
        if (!Array.isArray(q) || p.length !== q.length) return false
        for (let i = 0; i < p.length; i++) if (!node(p[i], q[i], ctx)) return false
      } else if (p && typeof p === 'object') { if (!node(p, q, ctx)) return false }
      else if (p !== q) return false
    }
    return true
  }
  return node(A, B, { strict: false, inWith: false, fnBody: false })
}
