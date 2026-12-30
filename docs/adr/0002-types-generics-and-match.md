# 0002. Types, generics and `match`

Status: Accepted

## Context

A bound was checked by the interface's name only, so a type implementing
`Show<u8>` passed where `Show<str>` was asked for and a `u8` ended up in a `str`.
Bounds on a generic `struct` were not checked, a `struct` could be a bound, and
a `struct` that contained itself passed `check`. Inference took the first
argument's type, so `pick(1, x)` failed where `pick(x, 1)` did not. `match` had
no negative, range or alternative patterns, never said an arm was dead, and a
misspelled variant bound a name that matched everything.

## Decision

- A bound is an interface with its type arguments, compared exactly. It may
  decide another generic (`X: Show<T>`). It is checked where a value is built and
  where a generic function is called, and in every type written.
- `Eq` belongs to the language: every value compares with `==`. `Ord` is an
  interface with `compare`, which numbers and `str` already answer.
- A method that takes `Self` cannot be called on an interface value, and in a
  class hierarchy `Self` is the highest class that implements the interface.
  Without this an object of one class was read as another.
- Literals and `None` are inferred after the other arguments.
- `match` takes negative literals, integer ranges and `|`. Alternatives cannot
  bind names. Exhaustiveness and dead arms are one question, whether a pattern is
  useful, and integers are split at the edges of the ranges written.
- A dead arm is a warning; a missing case is an error.
- Over a type with variants, a capitalized name that is not one is an error.
- Arms may have an `if` guard, which covers nothing. `match` is also an
  expression, whose arms give one value or leave.
- `check` follows which type parameter is handed to which, through calls, the
  types a type holds and the methods a value can be asked for, and refuses a
  cycle that makes a type larger.

- A tuple type is written `(A, B)`, and parentheses around one type group it,
  so an optional list has a name of its own: `([]u8)?`.

## Consequences

- The growth check does not see which calls can happen: a recursion that would
  stop at run time is refused too, as in C#.
