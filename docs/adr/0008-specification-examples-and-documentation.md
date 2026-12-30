# 0008. Specification, examples and documentation

Status: Accepted

## Context

The specification is the source of what Lunitte does, so it was read against the
code by running what it says. That found it describing writing a `format`, which
does not exist, and a baseline program (`example.txt`) that `check` accepted and
`run` refused. Running the text also found faults in the code: `check` accepted
expressions in a `format` that failed on a file, `meta` could not negate a value
or index bytes, and the `meta` of an invalid file was shown as zeros.

## Decision

- The specification says what is implemented. Writing a `format` stays in it as
  the rules it will obey, marked as not yet implemented.
- `check` refuses what cannot run: unknown kinds of expression in a `format`,
  `Format` and `Writer` as written types, and whatever cannot be compiled in any
  function, called or not.
- A report and its `meta` are values. Each layer and each key says whether it is
  there, and one that is not is `void`: no value is made up.
  `inspect file using F` fails instead, since its fields have plain types.
- Every program shown is run. `examples/tour.lun` replaces `example.txt`, has its
  own tests, and the suite runs it with `run` and `build`.

## Consequences

- A report is three words and its `meta` an object, whatever the clauses.
- Generic functions and the methods of generic types are compiled, and so
  refused, only with the types they are used with.
