# 0007. Tooling

Status: Accepted

## Context

The tools work on files that others write: a project to format may be a
download. Trying them that way found that `fmt` wrote through a link left at the
name of its temporary file, and replaced a formatted link with a plain file.
`check` and the other commands of one file ignored a second one, a closed pipe
ended the toolchain with a panic, and the WASM host changed the bytes its caller
gave it. The language server carried the last three shortcuts of Foundation.

## Decision

- `fmt` writes a new file, under a name that must not exist, and renames it over
  the one that was read. A link is followed and stays a link.
- A command refuses arguments it would ignore. Output nobody reads is dropped.
- The language server keeps the last check of each open file and makes it again
  only when a file that was read says something else. Opening, saving or closing
  discards them all, since a module or a manifest may have appeared.
- After a `.`, the file is checked with a marker where the name is being typed,
  and the checker says what a value of that type has. Completion, go to
  definition and hover use it. The parser needs no error recovery: a top-level
  declaration that does not parse is left out of that check, and so is the rest
  of the one being typed in when it is what fails.

## Consequences

- Typing checks only the programs that read the file being typed.
- Completion after a `.` costs one more check, a few when the statement is
  unfinished: about a millisecond on `examples/tour.lun`.
- A statement that does not parse before the cursor, in the same declaration,
  still offers every member.
- A formatted file is a new file: it keeps its permissions, and hard links to the
  old one keep the old text. On WASI permissions are not kept.
