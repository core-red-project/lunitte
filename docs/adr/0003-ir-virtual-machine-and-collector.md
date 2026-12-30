# 0003. IR, virtual machine and collector

Status: Accepted

## Context

`==` gave up after 64 levels, so comparing two equal lists of 100 linked objects,
or two equal rings, stopped the program. An object header kept its count in bits
that reached the mark of a moved object at 2^31 elements, which a file read into
bytes can reach. The collector allocated for every object it scanned and string
comparison for every string. Some valid programs were refused only when lowered,
with a message that blamed the compiler.

## Decision

- Nothing that walks the heap recurses on the data. `==` keeps its own list of
  what is left and takes a pair of objects met again as equal.
- A header is 24 bits of layout, 39 of count and one mark.
- The collector stays a copying one over a single space, with no generations:
  its cost is the live data, and no program here has shown that to matter.
- What a cursor reads of a `format` with `meta` is a different kind of value
  from what `inspect` gives. Holding both in one variable is refused, and the
  message says why. Without `meta` the two are one kind.
- A codec whose `decode` cannot fail is a codec like any other.
- `check` refuses to `emit` a value that holds an unhandled result, and says
  what a codec must be when `via` names something else.

## Consequences

- `check` refuses the mix of the two records wherever it is written: what a
  cursor reads has a type without `meta`.
- A program whose live data is large pays to copy it at each collection, once:
  the new space is asked for at its final size.
- Handles of the runtime are not collected: see
  [ADR 0005](0005-binary-engine-and-formats.md).
