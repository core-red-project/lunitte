# 0001. Annotations and the front end

Status: Accepted

## Context

Lunitte is meant to be a low-level language with a JVM-like, annotation-heavy
syntax. Annotations could be declared and reflected, but not written on enum
variants or parameters, took only positional arguments, and two of the built-in
ones did nothing: nothing ran `@test` functions and `@deprecated` warned nowhere.
The parser told struct literals apart by capitalization, so a `struct` with a
lowercase name could not be constructed.

## Decision

- Annotations go before declarations, fields, variants and parameters. Arguments
  are literals, by position and then by name, with defaults. Writing one twice on
  the same thing is an error.
- Every built-in annotation does something: `@override` is checked, `@test` is
  run by `lunitte test`, `@deprecated` warns, `@endian` sets the byte order and
  `@target` limits where an annotation may be written.
- Arguments may be lists of literals, for `[]T` parameters. A `type` parameter
  takes the name of a declared type, checked and read as `str`.
- An argument may be another annotation, for a parameter of that annotation's
  type.
- `@inherited` gives a subclass the annotation of its nearest base; without it
  each declaration answers for itself.
- `on` and `members` are answered while checking; `of` asks a value for its class
  through the method table.
- `lunitte test` checks and compiles the program once, with every `@test` as an
  entry point, and runs each in a machine of its own, or with `--native` in one
  executable, a process each.
- A test names its files in `@test(args: [..])` and takes them as `main` does.
  They are relative to its source and cannot leave that directory, links
  followed.
- `Name { … }` is a literal whatever the capitalization, except right before a
  block, where `{` opens the block and a literal needs parentheses (as in Rust).
- A string is UTF-8 or a lexical error. Names are ASCII.
- A modifier that would have no effect (`pub impl`, `protected struct`) is an
  error.

## Consequences

- A build carries only the annotations some `of` asks for: reflection costs
  nothing to a program that does not use it.
- A link changed while a test runs is not noticed: a test is run by whoever owns
  the directory.
