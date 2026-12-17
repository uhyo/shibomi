# How it works

shibomi gives the local variables of minified JavaScript new names, chosen so that gzip and Brotli find more repeated
text. This page explains how it picks the names, how it estimates compressed sizes fast enough to try thousands of
them, and how it checks the result. You do not need any of it to use shibomi: [the usage page](README.md) has
everything for that.

## Why names matter to a compressor

gzip and Brotli both work by finding text that appeared earlier and replacing it with a short reference: "copy 30
bytes from 1,200 bytes back". The more of a file is made of such repeats, the smaller it gets.

A minifier names variables to make the file *short*: the most-used variable in a function gets `e`, the next `t`, and
so on. It does not look at whether the text around a name has been seen before. Take two small functions that do the
same thing to different variables:

```js
function f(e,t){return e.width*t+e.height}function g(n,r){return n.width*r+n.height}
```

```js
function f(e,t){return e.width*t+e.height}function g(e,t){return e.width*t+e.height}
```

Both are 84 bytes. But in the second, `g`'s parameters have the same names as `f`'s, so everything after `function g`
repeats `function f` exactly, and DEFLATE (the algorithm inside gzip) stores it as one reference. The first compresses
to 62 bytes, the second to 50.

Real bundles are full of such near-repeats: functions that follow the same pattern, the same library helper inlined
twenty times, loops written the same way. shibomi looks for names that turn near-repeats into repeats. It cannot
reason its way to them, because what helps depends on everything else in the file and on the compressor's exact
rules, so it tries names and measures.

## What can be renamed

shibomi first analyzes the scopes of the minified code: every variable (a *binding*), every place its name is written,
and every other binding it must not share a name with, either because both are in the same scope or because one would
hide the other from a place that uses it.

Some bindings keep their names:

- names the outside world can see: globals, the top-level names of a script (a file with no `import` or `export`),
  and what a module imports and exports (`export{a}` may become `export{e as a}`, so the exported name stays `a`);
- everything a direct `eval(...)` or a `with` statement could reach, because their names are looked up at run time;
- property names, object keys, labels and `#private` names, which are not variables at all.

Everything else is a local variable, and its name is free to change, as long as it does not collide with a
binding it must not share a name with.

## The search

The search starts from a set of names (the *start*) and improves it pass by pass:

1. **Starts.** By default there are two: the names already in the file (`input`), and a fresh assignment in which the
   most-used variable gets the shortest free name (`frequency`). Each start is searched separately, and the smallest
   result wins.
2. **A pass** visits the bindings that can be renamed, most-used first. For each one it takes up to 10 candidate names
   that are free (no collision) and no longer than the current name, estimates how large the compressed file would
   be with each, and keeps the best. So the search never makes a name longer.

   It also tries a few **swaps**: when the name that would fit best is already taken by one other variable that
   collides with this one, the two trade names, if the other variable can take this one's name. Without swaps, a
   pass that renames one variable at a time often gets stuck with two variables each holding the name the other
   should have. Swaps make the result about 0.5–2% smaller again on real bundles and cost about 1.5–2 times the time
   per pass. Names that the file also uses for globals are never traded.
3. **After each pass**, the whole file is compressed for real, with the compressor and level you asked for. The best
   version so far is remembered, starting with the input itself. The estimate in step 2 is close but not perfect, so
   a pass can occasionally make the real size a little worse; the remembered best is what comes out. That is why the
   result is never larger than the input.
4. Passes repeat until 6 have run (`passes`; 12 when the search runs in JavaScript, which has no swaps) or a pass
   changes nothing.

The order of the work is fixed: candidates of one binding are estimated in parallel, but the choice between them does
not depend on which finishes first. The same input and options always give the same output, whatever the machine.

## Estimating fast

The search estimates a compressed size for every candidate name of every binding in every pass: hundreds of thousands
of estimates for a large bundle. Compressing the whole file each time would take hours. So shibomi models the
compressor instead of running it.

**For gzip,** shibomi parses the file once the way zlib does at level 6: at each position it looks for the longest
earlier match among recent occurrences of the next three bytes (128 at most), with zlib's lazy matching, which checks
whether waiting one byte gives a longer match. It prices every literal and every match from how often they occur in
the whole file, as the Huffman codes of DEFLATE would.

To estimate a candidate name, it does not parse the file again. It re-parses only small windows: around each place
the name is written, around later matches that copied text from those places, and around later text that becomes a
copy of the new text. A window ends as soon as its parse lines up with the original parse again. The change in price
inside the windows is the estimate. On react, these estimates are off by 1.4 bytes on average and have the right sign
96% of the time. When a rename is accepted, the parse is patched in the same windows, so the next estimate starts
from the current file.

**For Brotli,** a second model imitates Brotli at quality 11: matches can reach back across the whole file instead of
32 KiB; repeating the last distance is nearly free, as in Brotli's distance cache; literals are priced in 64 contexts
by the bytes before them; and matches by Brotli's length and distance codes. Brotli is harder to predict than gzip,
because its encoder splits the file into blocks and clusters contexts in ways that a rename in one place can disturb
elsewhere, so its estimates are rougher and its gains are a little smaller.

**For both,** shibomi keeps one model of each and adds the two estimates. After each pass it accepts the new names only
if neither real size has grown above the input's.

This runs in a native binary written in Rust, using [oxc](https://oxc.rs) to parse, on all cores. Without the binary,
shibomi runs an older JavaScript search that estimates by compressing a slice of the file with zlib; it is 5 to 10
times slower and usually saves less.

## The check

Every result is checked before it is used, by an analysis that has nothing in common with the one that chose the
names: shibomi parses the input and the output again with espree, and analyzes their scopes with eslint-scope (the
search uses oxc, or Babel in the JavaScript search). The two syntax trees must be identical except for the names of
variables, and every use of a variable must point to the same declaration in both. A result that fails is thrown
away, and the plugin leaves that chunk as the bundler wrote it.

## The shape step (optional)

With `shape: true` (`--shape`), shibomi first changes a few things whose spelling does not matter to the program,
choosing for each the spelling that compresses best, and then renames as usual:

- moves function declarations within their block, where they are hoisted anyway and nothing else moves;
- writes comparisons the other way round (`a===b` or `b===a`) where neither side can call anything;
- swaps the branches of `a===b?x:y` into `a!==b?y:x`, and reorders `&&` and `||` chains of side-effect-free tests.

Almost all of the gain comes from moving functions, which lets similar functions sit next to each other. The shaped
code gets its own check, which allows exactly these changes and nothing else. This step can save another 1.5% of gzip
on some bundles, but it takes longer and can make Brotli a little larger, so it is off by default.

## The cache, and why the time is spent

The time goes almost entirely into estimates, so it grows with the number of bindings and the length of the file. The
plugin stores the chosen names for each chunk under a hash of its exact code and the options. When a chunk comes back
unchanged, shibomi takes the stored names, runs the check, and skips the search.

## Source maps

Renaming only changes the length of names, so every position in the output can be computed exactly from the input:
each mapping moves along its line by the sum of the length changes before it. shibomi rewrites your bundler's map that
way, and gives every renamed identifier the original name it had in that map, so debuggers and stack traces show your
own names.

## Limits

- **Only names.** shibomi does not reprint or restructure code (apart from the optional shape step). Run it after your
  minifier, not instead of one.
- **Search, not proof.** On large files the search is still finding improvements when it stops. More passes usually
  help a little; the default is a balance with build time. Different starts end up about 0.1–1% apart, so the result
  is a good one, not the best one.
- **zlib versions differ slightly.** Node's zlib and the standard zlib in the binary give sizes up to about 200 bytes
  apart on large files. Final choices are measured with Node's.
- **Plain JavaScript.** The input must be JavaScript (no JSX or TypeScript), which every bundler's output is.

The numbers behind this page are in [bench/results.md](../bench/results.md) and [native/README.md](../native/README.md).
