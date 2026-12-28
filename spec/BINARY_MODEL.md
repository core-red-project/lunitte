# Lunitte Binary Model Specification (v0.1 Draft)

> **Propósito:** Definir los tipos binarios, primitivas de longitud/offset, `ByteView`, `BinaryCursor`, semántica de `format`/`chunk`/`repeat`/`verify`, y validar la expresividad del modelo contra **PNG**, **ELF** y **ZIP**.

---

## 1. Tipos Numéricos, Endianness y Semántica Dimensional

### 1.1 Primitivas de Representación
* **Enteros sin signo:** `u8`, `u16le`, `u16be`, `u32le`, `u32be`, `u64le`, `u64be`.
* **Enteros con signo:** `i8`, `i16le`, `i16be`, `i32le`, `i32be`, `i64le`, `i64be`.
* **Flotantes IEEE-754:** `f32le`, `f32be`, `f64le`, `f64be`.
* **Enteros de longitud variable (para formatos como LEB128/VLQ):** `uleb128`, `sleb128`.

### 1.2 Tipos Dimensionales (`Offset`, `Length`, `ByteCount`)
Para evitar errores de mezcla entre posiciones absolutas, tamaños de campos y conteos de bytes:
* `Offset`: Posición absoluta desde el inicio del recurso binario (`u64`).
* `Length`: Dimensión o longitud declarada de una estructura o secuencia (`u64`).
* `ByteCount`: Cantidad física de bytes leídos, escritos o disponibles (`u64`).
* Las conversiones entre `u32be`/`u64le` y `Offset`/`Length`/`ByteCount` son explícitas (`as Offset`, `as Length`).

### 1.3 Secuencias y Vistas Binarias
| Sintaxis / Tipo | Categoría Interna | Significado |
| :--- | :--- | :--- |
| `[N]u8` (ej. `[4]u8`) | `FixedArray<u8, N>` | Array estático de exactamente `N` bytes conocidos en compilación. |
| `[len]u8` | `DynamicSequence<u8, len>` | Secuencia cuya longitud depende de un campo previo en el layout. |
| `ByteView` | Vista prestada zero-copy | Ventana inmutable sobre una región de `Binary` o `Stream`. No posee memoria propia ni copia bytes. |
| `Stream` | Flujo incremental | Secuencia de `ByteView` producida por chunks sin cargar el recurso completo. |

---

## 2. Semántica de `format`, `chunk`, `repeat` y `verify`

### 2.1 `chunk` Intrínseco
`chunk` representa el patrón estándar `length + kind + data + crc`:
```lunitte
chunk {
    len:  u32be,
    kind: [4]u8,
    data: [len]u8,
    crc:  u32be,
}
```
La forma abreviada `chunk b"IHDR" { data: struct { ... }, crc: ... }` es azúcar sintáctico que:
1. Verifica que `kind == b"IHDR"`.
2. Valida que `len` coincida con el tamaño en bytes de `data: struct { ... }`.

### 2.2 `repeat ... as ... until`
* `repeat <spec> as <ident> { ... } until <cond>` introduce `<ident>` en el scope de cada iteración.
* La condición `<cond>` se evalúa **después** de parsear el elemento actual, por lo que el elemento que satisface `until` **sí se incluye** en la colección (ej. `IEND` en PNG).

Un `chunk` solo declara `data` y `crc`; `data` debe ocupar exactamente `len` bytes.

### 2.3 `verify` (Checksums e Integridad)
Leer un checksum no implica verificarlo. La cláusula `verify` declara una comprobación de integridad:
```lunitte
crc: u32be verify CRC32 { covers: kind..data }
```
`covers` nombra campos del mismo struct; `a..b` incluye ambos. Se comprueba al terminar el struct.
Si el valor calculado sobre `covers` difiere del campo leído, la validación estructural falla con `IntegrityError::ChecksumMismatch`.

---

## 3. `BinaryCursor` (Parsing Imperativo)

Para formatos con tablas cruzadas o lógica condicional compleja:
* `let mut cursor = bin.cursor();`
* Operaciones:
  * `cursor.read<T>() -> T ! ParseError, BoundsError`
  * `cursor.peek<T>() -> T ! ParseError, BoundsError`
  * `cursor.seek(pos: Offset) -> void ! BoundsError`
  * `cursor.skip(n: Length) -> void ! BoundsError`
  * `cursor.position() -> Offset`
  * `cursor.remaining() -> ByteCount`
  * `cursor.align(boundary: Length) -> void ! BoundsError`

---

## 4. Prueba de Estrés del Modelo: PNG, ELF y ZIP

Para confirmar que el DSL no requiere excepciones especiales por formato:

### 4.1 PNG (Chunks secuenciales + CRC)
Ya expresado en [example.txt](file:///Users/ti/Downloads/Core%20Red/lunitte/example.txt): `sig @0`, `layout @8`, `chunk b"IHDR"`, `repeat chunk as current until current.kind == b"IEND"`, `verify CRC32`.

### 4.2 ELF64 (Offsets absolutos + tablas referenciadas)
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
*Nota:* `@(header.e_shoff as Offset)` demuestra que el mismo mecanismo `@offset` resuelve saltos a tablas arbitrarias sin casos especiales.

### 4.3 ZIP (Local File Headers + End of Central Directory)
```lunitte
format Zip {
    mime: "application/zip",
    ext:  ["zip"],

    sig @0 { b"PK\x03\x04" }

    layout @0 {
        entries: repeat struct {
            sig:            [4]u8 == b"PK\x03\x04",
            version:        u16le,
            flags:          u16le,
            compression:    u16le,
            mod_time:       u16le,
            mod_date:       u16le,
            crc32:          u32le,
            comp_size:      u32le,
            uncomp_size:    u32le,
            name_len:       u16le,
            extra_len:      u16le,
            name:           [name_len]u8,
            extra:          [extra_len]u8,
            payload:        [comp_size]u8,
        } as entry until peek::<[4]u8>() != b"PK\x03\x04",
    }
}
```
*Nota:* `peek::<[4]u8>()` en `until` permite detener la secuencia de entradas locales justo antes del Central Directory (`PK\x01\x02`), manteniendo la misma sintaxis de cursor/layout.
