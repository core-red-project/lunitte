# ADR 0012: How the language server follows names

## Context

The language server found declarations by name in the tokens. That is enough to
jump somewhere, and not to rename: two things called the same were one.

## Decision

- The parser notes each name it takes and the part it plays, with the scopes
  around it. The server has no grammar of its own.
- Which member follows a `.`, which variant a bare name in a pattern is, and
  which member a reflection names in quotes, is what the type checker found.
- A method, what it overrides and what implements it are renamed together.
- A rename is made on a copy first. It is refused unless what checked still
  checks and every name stands for what it did.
- Also refused: names of the language or of a dependency, names declared in a
  `format`, which `inspect` shows, and `main`.
- References and rename read the project: every `.lun` file under the folder of
  `lunitte.toml`, or those beside the file when there is none. A file that does
  not check stops a rename only when it writes the name and reaches the files
  being changed.

## Consequences

- A rename checks the project before and after: 75 ms for 2500 uses in 12 500
  lines.
- A file with type errors is read with what the checker found of it, and one
  that does not parse without the declarations that fail. References inside
  those are missed.
- A string that a program compares with what `members` gives is not a
  reference.
