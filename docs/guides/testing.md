# Testing

```text
@test
fn adds() {
    assert(1 + 1 == 2);
}

@test(args: ["fixtures/tiny.png"])
fn reads_the_header(args: []Path) -> void ! IoError
    with cap::read(args[0])
{ ... }
```

```bash
lunitte test <file|dir>             # in the virtual machine
lunitte test <file|dir> --native    # built as one executable
lunitte test <file> --json          # one object per result
```

* A test fails by a failed `assert`, an escaped error or a trap. The others
  still run.
* Fixture paths are relative to the test's file and cannot leave its folder.
* `--max-memory` and `--timeout` apply to each test on its own.
