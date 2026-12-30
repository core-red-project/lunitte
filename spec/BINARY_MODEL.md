# Lunitte Binary Model Specification (v0.1 Draft)

> **Purpose:** Define binary types, length/offset primitives, `ByteView`, `Cursor`, `format`/`chunk`/`repeat`/`verify` semantics, and validate the model's expressiveness against **PNG**, **ELF**, and **ZIP**.

---

## 1. Numeric Types, Endianness, and Dimensional Semantics

### 1.1 Representation Primitives
* **Unsigned integers:** `u8`, `u16le`, `u16be`, `u32le`, `u32be`, `u64le`, `u64be`.
* **Signed integers:** `i8`, `i16le`, `i16be`, `i32le`, `i32be`, `i64le`, `i64be`.
* **IEEE-754 floats:** `f32le`, `f32be`, `f64le`, `f64be`.
* `f80` and `f128` are read losslessly as type `f128`. It has no arithmetic: convert explicitly with `as f64`.
* **Variable-length integers (for formats like LEB128/VLQ):** `uleb128`, `sleb128`.

### 1.1.1 File Representation

| Family | Types |
| :--- | :--- |
| Integers | `u24`, `u40`, `u48`, `u128` and their `i` counterparts, with `le`/`be` suffix |
| Bits | `u1`…`u64` inside `bits { }`, with `msb` or `lsb` ordering |
| Floats | `f16`, `bf16`, `f80`, `f128` |
| Fixed-point | `fixed<16,16>`, `fixed<2,14>` |
| Variable-length | `vlq`, `zigzag`, `synchsafe` |
| Text | `utf8`, `utf16le`, `utf16be`, `ascii`, `latin1`; fixed, null-terminated, or length-prefixed |
| Time | `unix32`, `unix64`, `dos_datetime`, `filetime`, `hfs_time` |
| Identifiers | `fourcc`, `uuid`, `guid` |
| Other | `bool`, `bcd` |

Byte order can also be set with `@endian(little|big)`.

Anything not built in can be added by the user with a codec, without touching the compiler:

```lunitte
class Ebcdic implements Codec<str> {
    fn decode(&self, input: &mut Cursor) -> str ! ParseError { ... }
    fn encode(&self, value: str, out: &mut Writer) -> void ! IoError { ... }
}
```

A codec is a fieldless, non-generic `class` implementing `Codec<T>`, where `T` is an integer, float, `bool`, `str`, or `[]` of them. `decode` runs in isolation: it sees only the bytes of its region, with no capabilities or files, and must consume all of them. A `decode` that cannot fail omits `!`. If it returns an error or leaves trailing bytes, the `format` structure is invalid; if it traps, the program terminates. Codecs may read other codecs up to 64 levels deep.

### 1.2 Dimensional Types (`Offset`, `Length`, `ByteCount`)
To prevent mixing absolute positions, field sizes, and byte counts:
* `Offset`: Absolute position from the start of the binary resource (`u64`).
* `Length`: Declared dimension or length of a structure or sequence (`u64`).
* `ByteCount`: Physical count of bytes read, written, or available (`u64`).
* Conversions between `u32be`/`u64le` and `Offset`/`Length`/`ByteCount` are explicit (`as Offset`, `as Length`).

### 1.3 Sequences and Binary Views
| Syntax / Type | Internal Category | Meaning |
| :--- | :--- | :--- |
| `[N]u8` (e.g. `[4]u8`) | `FixedArray<u8, N>` | Static array of exactly `N` bytes known at compile time. |
| `[len]u8` | `DynamicSequence<u8, len>` | Sequence whose length depends on a prior field in the layout. |
| `ByteView` | Zero-copy borrowed view | Immutable window over a region of `Binary` or `Stream`. Owns no memory and copies no bytes. |
| `Stream` | Incremental stream | Sequence of `ByteView`s produced in chunks without loading the entire resource. |

---

## 2. Semantics of `format`, `chunk`, `repeat`, and `verify`

### 2.1 Intrinsic `chunk`
`chunk` represents the standard `length + kind + data + crc` pattern:
```lunitte
chunk {
    len:  u32be,
    kind: [4]u8,
    data: [len]u8,
    crc:  u32be,
}
```
The shorthand `chunk b"IHDR" { data: struct { ... }, crc: ... }` is syntactic sugar that:
1. Verifies `kind == b"IHDR"`.
2. Validates that `len` matches the byte size of `data: struct { ... }`.

### 2.2 `repeat ... as ... until`
* `repeat <spec> as <ident> { ... } until <cond>` binds `<ident>` in the scope of each iteration.
* `<cond>` is evaluated **after** parsing the current element, so the element that satisfies `until` **is included** in the collection (e.g. `IEND` in PNG).

A `chunk` only declares `data` and `crc`; `data` must occupy exactly `len` bytes.

### 2.3 `verify` (Checksums and Integrity)
Reading a checksum does not imply verifying it. The `verify` clause declares an integrity check:
```lunitte
crc: u32be verify CRC32 { covers: kind..data }
```
`covers` names fields of the same struct; `a..b` includes both. Verification runs at the end of the struct.
If the value computed over `covers` differs from the read field, structural validation fails with `IntegrityError::ChecksumMismatch`.

---

## 3. `Cursor` (Imperative Parsing)

For formats with cross-referenced tables or complex conditional logic:
* `let mut cursor = bin.cursor();`
* Operations:
  * `cursor.read<T>() -> T ! ParseError, BoundsError`
  * `cursor.peek<T>() -> T ! ParseError, BoundsError`
  * `cursor.seek(pos: Offset) -> void ! BoundsError`
  * `cursor.skip(n: Length) -> void ! BoundsError`
  * `cursor.position() -> Offset`
  * `cursor.remaining() -> ByteCount`
  * `cursor.align(boundary: Length) -> void ! BoundsError`
* `T` is a primitive, a `format`, or `[n]T`. A `format` read this way sees from the cursor's position to the end of the file.

---

## 4. Stress-Testing the Model: PNG, ELF, and ZIP

To confirm the DSL requires no format-specific special cases:

### 4.1 PNG (Sequential Chunks + CRC)
Already expressed in [example.txt](file:///Users/ti/Downloads/Core%20Red/lunitte/example.txt): `sig @0`, `layout @8`, `chunk b"IHDR"`, `repeat chunk as current until current.kind == b"IEND"`, `verify CRC32`.

### 4.2 ELF64 (Absolute Offsets + Referenced Tables)
```lunitte
format Elf64 {
    mime: "application/x-elf",
    sig @0 { b"\x7FELF" }

    layout @0 {
        ident: struct {
            magic:   [4]u8 == b"\x7FELF",
            class:   u8 == 2,
            endian:  u8 == 1,
            version: u8 == 1,
            osabi:   u8,
            pad:     [8]u8,
        },
        header: struct {
            e_type:      u16le,
            e_machine:   u16le,
            e_version:   u32le,
            e_entry:     u64le,
            e_phoff:     u64le,
            e_shoff:     u64le,
            e_flags:     u32le,
            e_ehsize:    u16le,
            e_phentsize: u16le,
            e_phnum:     u16le,
            e_shentsize: u16le,
            e_shnum:     u16le,
            e_shstrndx:  u16le,
        },
        sections @(header.e_shoff as Offset): [header.e_shnum]struct {
            sh_name:      u32le,
            sh_type:      u32le,
            sh_flags:     u64le,
            sh_addr:      u64le,
            sh_offset:    u64le,
            sh_size:      u64le,
            sh_link:      u32le,
            sh_info:      u32le,
            sh_addralign: u64le,
            sh_entsize:   u64le,
        },
    }
}
```
*Note:* `@(header.e_shoff as Offset)` demonstrates that the same `@offset` mechanism resolves jumps to arbitrary tables without special cases.

### 4.3 ZIP (Central Directory from End of File)
```lunitte
eocd @find_last(b"PK\x05\x06"): struct { ... },
directory @eocd.cd_offset: [eocd.count]struct {
    ...
    local @offset: struct { ... },
},
```
The full declaration is in [`formats/zip.lun`](../formats/zip.lun): `find_last` locates the end, and `@` offsets jump to the directory and each local header.

---

## 5. Bidirectional `format`

A single declaration both reads and writes. The compiler rejects any `format` it does not know how to invert.

### 5.1 Laws
1. `decode(encode(v)) == v` for every value `encode` accepts.
2. `encode(decode(b)) == b` is **not** guaranteed: writing is canonical. To preserve untouched regions, use editing (§5.4).

### 5.2 Derived Fields
When writing, the user does not assign fields that can be deduced from other fields:

| In Declaration | When Writing |
| :--- | :--- |
| `name: [name_len]u8` | `name_len` = length of `name` |
| `[n - 2]u8`, `[n * 4]u8` | `n` is solved (`+`, `-`, `*` by a constant) |
| `== value` | `value` is written |
| `chunk` | `len` and tag are computed |
| `verify CRC32` | computed and filled after the data |
| `x @off: T` | `T` is placed and `off` is filled |
| `derive expr` | computed on write; verified on read |

```lunitte
uncomp_size: u32le derive len(payload),
```

If two uses require different values for the same field, writing fails. An expression that cannot be inverted requires `derive`, or the `format` fails to compile.

In `repeat … until`, writing verifies that only the last element satisfies the condition.

### 5.3 Additional Constructs

```lunitte
// Variants: when writing, the tag comes from the chosen variant.
body: match kind {
    b"fmt " -> WaveFormat,
    _       -> [size]u8,
},

payload: [comp_size]u8 via Deflate,      // sub-file transformed by a codec
data @self + entry_offset: [size]u8,     // relative to the enclosing struct
eocd @find_last(b"PK\x05\x06"): Eocd,    // search from end of file
children: repeat Box until end,          // recursion

format Jar extends Zip { ... }           // inherits layout; adds constraints and
                                         // `meta`; may only override `open` fields
```

With `via`, `len(payload)` is the decoded size and `comp_size` is the encoded size. Supported codecs are `Deflate`, `Zlib`, another `format` (consuming those exact bytes), or a user type implementing `Codec<T>`.

```lunitte
flags: bits lsb { encrypted: u1, options: u7 },   // must sum to whole bytes
require { layout.size > 3 }                       // constraints over parsed values
```

* Another `format`'s name may be used as a field type, including one imported via `use`.
* `name: value expr` is a computed field: it reads no bytes. Combined with `match`, it lets a value come from different places (e.g., ZIP64).
* `remaining` is the number of bytes left in the current region; `find(list, cond)` returns the first element matching `cond`; `list[i]` indexes.
* From a `match`, only fields common to all arms are accessible.
* `until end` consumes the rest of the current region (the file, or the bytes of a `via`).

### 5.3.1 Limits
Reading untrusted files is bounded: 64 nesting levels, 4,000,000 values, and 256 MiB decompressed. Exceeding these is a structural error.

Values returned by `inspect` and a cursor belong to the program with all their bytes: a file too large to hold in memory is read with `stream`, a cursor, or `binary()[a..b]`, or leaves large fields in place with `@lazy`. A file that changes while being read raises `IoError::ConcurrentModification`: checked on re-read, at the end of `inspect`, and before each cursor read.

### 5.3.2 `@lazy` Fields

`@lazy data: [size]u8` skips reading the field; its value is a `Binary` representing that slice of the file, supporting `len`, `[a..b]`, `cursor`, and `stream`. Its positions start at 0.

* `len` is known without reading the file.
* `verify` covers it like any other field, streaming it without retaining it in memory.
* If the file changed since the slice was captured, reading it raises `IoError::ConcurrentModification`; if closed, `IoError::ClosedResource`.
* Only valid for `[n]u8`: bytes produced by `via` are not in the file. Reading a `@lazy` field from a codec's input traps.

### 5.4 Operations

| Operation | Effect | Capability |
| :--- | :--- | :--- |
| `inspect file using Png` | Typed value, read-only (guarantees in LANGUAGE_SPEC §4) | `cap::read` |
| `Png::write(path, value)` | New file, canonical form | `cap::write` |
| `File::edit(path, Png)` … `commit()` | Updates fields and preserves the rest, including gaps and trailing bytes | `cap::read`, `cap::write` |

```lunitte
let mut edit = try File::edit(path, Png);
edit.ihdr.data.width = 640;      // affected CRCs are recomputed
try edit.commit();
```

Both writing and editing use a temporary file and `rename`: either the complete result is written or the original remains intact.
