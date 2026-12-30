# Lunitte Runtime Specification

> **Purpose:** Define the native abstractions, resource ownership/lifecycle, the error model, and the platform-agnostic `HostAdapter` contract for running Lunitte on Native OS, Web, and Custom Hosts.

---

## 1. The Native Abstractions

| Type | Responsibility | Ownership / Lifecycle |
| :--- | :--- | :--- |
| `File` | Physical or virtual file resource | Owned resource (explicit `close()` or `defer`). |
| `Binary` | Addressable byte sequence | Tied to the parent `File`. |
| `ByteView` | Immutable bytes, another name for `[]u8` | A value of the program. |
| `Cursor` | A position in a `Binary`, reading typed values | Tied to the parent `File`. |
| `Stream` | Incremental byte stream | Consumes chunks on demand; tied to the parent `File` or archive entry. |
| `Digest` | A SHA-256 being computed | Value of the program. |
| `Directory` | Hierarchical resource collection | Owned resource; `walk()` respects `cap::read`. |
| `Archive` | A ZIP | Owned resource; its entries do not outlive closing it. |
| `Format` | Declarative format description | Immutable, registered in the Format Registry. |
| `Metadata` | The `meta` of a report | Independent value (may outlive the resource). |
| `Signature` | Detected structural identity | Independent value. |
| `Encoding` | `Hex`, `Utf8` or `Base64` | Value. |

Their members are declared in [`std.lun`](../crates/lunitte-typecheck/src/std.lun).

---

## 2. Separation of Concerns

The runtime forbids collapsing these three dimensions:
1. **File Identity:** What format it appears to be (`Signature`, extension, MIME).
2. **File Structure:** Whether its bytes satisfy a `Format`'s `layout` and checksums.
3. **File Content:** The extracted data and `Metadata`.

A file may have `identity.matches(Png) == true` and `structure.ok == false`.

---

## 3. `HostAdapter` Contract (Platform-Agnostic)

The Lunitte specification **knows nothing** about `std::fs`, POSIX, Win32, or Web File APIs. All external access goes through the `HostAdapter` contract:

```rust
// The contract each host implements (crates/lunitte-core):
pub trait HostAdapter {
    fn open(&mut self, path: &str, mode: OpenMode, caps: &CapSet) -> Result<ResourceId, IoError>;
    fn read_at(&mut self, id: ResourceId, offset: Offset, buf: &mut [u8]) -> Result<ByteCount, IoError>;
    fn write_all_at(&mut self, id: ResourceId, offset: Offset, data: &[u8]) -> Result<(), IoError>;
    fn flush(&mut self, id: ResourceId) -> Result<(), IoError>;
    fn close(&mut self, id: ResourceId) -> Result<(), IoError>;
    fn stat(&self, id: ResourceId) -> Result<ResourceStat, IoError>;
    fn list_dir(&self, path: &str, caps: &CapSet) -> Result<Vec<DirEntry>, IoError>;
}
```

### Adapters
1. **`lunitte-host-native`:** Implements `HostAdapter` over the operating system filesystem.
2. **WASM Host** (`wasm/lunitte.mjs`): the CLI compiled for `wasm32-wasip1` uses the same native adapter; the WASI calls it imports are served by this module over memory, `File` / `Blob.slice()`, or OPFS (`FileSystemSyncAccessHandle`), or by a WASI runtime over the filesystem. A `Blob` is read-only, and in the browser `Blob` and OPFS require a Web Worker. `build` does not exist on WASM.
3. **`lunitte-host-memory` (Testing / Custom):** Implements `HostAdapter` over an in-memory VFS for deterministic testing and embedding.

### What a Program May Touch
* Capabilities are enforced by the runtime on open, not only by `check`: a path not declared by `main` yields `IoError::PermissionDenied`, compared literally as written.
* A `Path` comes from arguments, `walk`, or an archive entry—never from an arbitrary string. `walk` grants read access to what it finds inside the granted directory; `Archive` entries grant no capabilities.
* A filename that `walk` cannot represent as text produces `IoError::Other`.
* On Unix, opening what `walk` listed verifies it is still the same file: a symlink or replacement placed in its stead yields `IoError::ConcurrentModification`.
* An open file is considered changed if its size, modification time, or (on Unix) status-change time (`ctime`) changed—which no program can restore.
* `@test(args: [..])` may only name files inside the project.
* `check`, `run`, `test`, `build`, and `lsp` never use the network; only `fetch` and `update` do, using git without hooks or submodules. A downloaded package may only depend on what it ships and on `https` or `ssh` repositories.
* `inspect` on the CLI escapes control characters from the inspected file. `emit` writes strings verbatim.

---

## 4. Typed Error Taxonomy

The errors a program names, as [`std.lun`](../crates/lunitte-typecheck/src/std.lun) declares them. Their variants carry no data.

* **`IoError`:** `NotFound`, `PermissionDenied`, `UnexpectedEof`, `ConcurrentModification`, `ClosedResource`, `Corrupted` (an archive entry or compressed file does not match its size or CRC32), `Other`.
* **`BoundsError`:** `OutOfRange`.
* **`ParseError`:** `UnexpectedTag`, `InvalidLength`, `Truncated`, `LimitExceeded`.
* **`IntegrityError`:** `ChecksumMismatch`.
* **`FormatError`:** what `inspect` finds wrong with a file: `Signature`, `Bounds`, `Parse`, `Integrity`.

A capability a program lacks is found by `check`; at run time it is `IoError::PermissionDenied`. The CLI's messages add the details the variants leave out.

---

## 5. Memory and References

* Precise, copying garbage collector: the heap is an array of words and each object declares which of its fields are references.
* Collecting, copying, and comparing do not recurse on the call stack proportional to data depth: a structure as deep or cyclic as fits in memory will not overflow the stack.
* `class` instances are references. `&T` and `&mut T` point to values, can be stored and returned, and the collector keeps them alive. A `struct` is a value: its fields live inline, and `T?` allocates no heap memory for references.
* The collector reclaims memory; it **does not close resources**: `File`, `Directory`, and `Archive` are closed with `defer` or `close()`. Using a view of a closed resource yields `IoError::ClosedResource`.
* A cursor, digest, stream, `Binary`, directory, archive or file that nothing holds any more is freed. A file the program opened stays open until it is closed.
* There are no raw pointers in the Rust heap implementation: access uses bounds-checked indices and requires no `unsafe`.

---

## 6. Execution

* `lunitte run <file> [args...]` lowers the program to a typed intermediate representation (each generic monomorphized per used type) and runs `main`, which returns no value and takes either no parameters or arguments (`[]Path` or `[]str`).
* The program's capabilities are those declared in `main`'s `with` clause, over the arguments received. The host opens nothing outside them.
* **Error:** a value of an `enum`, declared with `!`. If it escapes `main`, the process exits with code 1.
* **Trap:** overflow, division by zero, out-of-bounds index, or call depth (10,000). Cannot be caught; exits with code 2 and reports `file:line:column`. Before exiting, pending `defer`s run from innermost to outermost; the host releases any remaining resources.
* `write_all_at` overwrites existing bytes; writing past the end is `BoundsError`. Resizing a file belongs to `format`.
* `Directory::walk()` and `list_dir` do not follow symlinks and skip anything that is not a regular file or directory.

### 6.1 Limits
Whoever runs a program may limit it; the program cannot set its own limits.

| Limit | `run` and `test` | Executable |
|---|---|---|
| Memory: bytes, or with `K`, `M`, `G` | `--max-memory 64M` | `LUNITTE_MAX_MEMORY` |
| Time: seconds, decimals allowed | `--timeout 2.5` | `LUNITTE_TIMEOUT` |

* `run` and `test` also read the variables; a flag wins. In `run` the flags come before the file: what follows it belongs to the program.
* Reaching a limit ends the program with code 2, after what it had emitted. No `defer` runs.
* Memory counts the values of the program. A program is stopped when what it holds passes fifteen sixteenths of the limit. The process takes more than the limit: the collector copies, and the runtime has buffers of its own, bounded elsewhere.
* In `test` each test has the limits to itself. Each codec run by `inspect` has its own memory.

### 6.2 Executables
`lunitte build <file|dir> [-o <output>] [--release]` produces a native executable for the host machine. It behaves like `lunitte run`: same permissions, output, messages, exit codes, traps, and `defer`. `--release` optimizes more and takes longer to compile; it changes nothing the program does, and its only difference is that a trap is reported without the calls above it (§6.3).

* The entire program is compiled to machine code from the same intermediate representation that `run` executes: there is no interpreter inside the executable.
* The executable embeds the text of its `format` declarations, not the rest of the sources, and does not need `.lun` files at runtime.
* Linking uses the system C compiler (`cc`, or `CC`) and the runtime library shipped alongside `lunitte` (or `LUNITTE_RT`). With `--release` the program is compiled and linked by `clang` (or `CLANG`), version 15 or later.
* The program runs on a thread with its own stack so recursion reaches the same depth on every platform.

### 6.3 What Is Reported

* A trap names its place and, under it, the calls it happened under, innermost first, as `  called from file:line:column in `name``. Of a deep recursion only both ends are written.
* `build --release` writes the first line only: keeping the calls costs every call that goes deeper.
* `check`, `lint`, `run`, `test` and `build` take `--verbose`, which says on standard error what was done and how long it took, and `--json`. With `--json` each diagnostic is one object on a line of standard error: `severity`, `code`, `message`, `file`, `line`, `column`, `end_line`, `end_column`, `note`, `help`. Lines and columns count from 1 and the end is exclusive; what is unknown is `null`.
* `test --json` writes on standard output `{"test", "passed", "message"}` for each test and then `{"passed", "failed"}`.
* `lint` exits with 1 when it reports anything, warnings included. It does not report on dependencies.
* `doctor` exits with 1 when something that `check`, `run` or `build` needs is missing.
