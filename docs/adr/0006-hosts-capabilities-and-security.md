# 0006. Hosts, capabilities and security

Status: Accepted

## Context

The files a program inspects and the packages it downloads are written by
others. Attacking both found four gaps: the in-memory host listed
`logs-secret` for a grant on `logs`; a downloaded package could depend on any
repository on the machine; `lunitte inspect` printed the control characters of
a file to the terminal; and a file name that is not UTF-8 was opened under
another name.

## Decision

- The runtime enforces capabilities on every open, by the path as written. The
  checker reports the same mistakes earlier but is not the barrier.
- A downloaded package reaches only what it carries and repositories over
  `https` or `ssh`. The root project may name any directory or repository.
- `inspect` escapes control characters. `emit` writes text as it is: it is the
  output of the program.
- A directory with a name that is not UTF-8 is not walked: an error is better
  than an audit that skips a file without saying so.

## Consequences

- On Unix, what `walk` listed is opened only if its device and file number are
  still the same, so a link or another file put in its place is refused. A
  directory is checked before and after it is listed; swapping it twice during
  that one listing would go unseen.
- On Unix, a change is seen through the change time, even when the size and the
  modification time are put back. Changing only the permissions or the name of
  an open file counts as a change too. Two writes within one step of a coarse
  file clock can still look like none.
- Running a program or its tests is running its code on the files granted to
  it. Time and memory are limited only when whoever runs it says so.
- The tests run 400 mutated files and sources on every check; `LUNITTE_FUZZ`
  runs more. It is not coverage-guided fuzzing.
- Limits of time and memory are set by whoever runs a program, with flags or the
  environment, and end it without running its `defer`s. They are not
  annotations: a limit the limited code writes limits nothing.
- The memory limit counts the heap, not the process. A built program watches the
  clock from another thread; the virtual machine looks at it every so often, so
  one long operation of the runtime finishes first.
