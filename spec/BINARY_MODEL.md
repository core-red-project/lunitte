# Lunitte Binary Model Specification (v0.1 Draft)

> **Propósito:** Definir los tipos binarios, primitivas de longitud/offset, `ByteView`, `Cursor`, semántica de `format`/`chunk`/`repeat`/`verify`, y validar la expresividad del modelo contra **PNG**, **ELF** y **ZIP**.

---

## 1. Tipos Numéricos, Endianness y Semántica Dimensional

### 1.1 Primitivas de Representación
* **Enteros sin signo:** `u8`, `u16le`, `u16be`, `u32le`, `u32be`, `u64le`, `u64be`.
* **Enteros con signo:** `i8`, `i16le`, `i16be`, `i32le`, `i32be`, `i64le`, `i64be`.
* **Flotantes IEEE-754:** `f32le`, `f32be`, `f64le`, `f64be`.
* `f80` y `f128` se leen sin pérdida como el tipo `f128`. No tiene aritmética:
  se convierte explícitamente con `as f64`.
* **Enteros de longitud variable (para formatos como LEB128/VLQ):** `uleb128`, `sleb128`.

### 1.1.1 Representación de archivos

| Familia | Tipos |
| :--- | :--- |
| Enteros | `u24`, `u40`, `u48`, `u128` y sus `i`, con sufijo `le`/`be` |
| Bits | `u1`…`u64` dentro de `bits { }`, con orden `msb` o `lsb` |
| Flotantes | `f16`, `bf16`, `f80`, `f128` |
| Punto fijo | `fixed<16,16>`, `fixed<2,14>` |
| Longitud variable | `vlq`, `zigzag`, `synchsafe` |
| Texto | `utf8`, `utf16le`, `utf16be`, `ascii`, `latin1`; fijo, terminado en cero o con prefijo |
| Tiempo | `unix32`, `unix64`, `dos_datetime`, `filetime`, `hfs_time` |
| Identificadores | `fourcc`, `uuid`, `guid` |
| Otros | `bool`, `bcd` |

El orden de bytes también puede fijarse con `@endian(little|big)`.

Lo que no esté aquí lo añade el usuario con un codec, sin tocar el compilador:

```lunitte
class Ebcdic implements Codec<str> {
    fn decode(&self, input: &mut Cursor) -> str ! ParseError { ... }
    fn encode(&self, value: str, out: &mut Writer) -> void ! IoError { ... }
}
```

Un codec es una `class` sin campos ni genéricos que implementa `Codec<T>`, con
`T` entero, float, `bool`, `str` o `[]` de ellos. `decode` se ejecuta aislado:
solo ve los bytes de su región, sin capacidades ni archivos, y debe consumirlos
todos. Un `decode` que no puede fallar omite el `!`. Si devuelve un error o
sobran bytes, la estructura del `format` no es
válida; si cae en una trampa, el programa termina. Los codecs pueden leer otros
codecs hasta 64 niveles.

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

## 3. `Cursor` (Parsing Imperativo)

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
* `T` es un primitivo, un `format` o `[n]T`. Un `format` leído así ve desde la posición del cursor hasta
  el final del archivo.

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

### 4.3 ZIP (directorio central desde el final)
```lunitte
eocd @find_last(b"PK\x05\x06"): struct { ... },
directory @eocd.cd_offset: [eocd.count]struct {
    ...
    local @offset: struct { ... },
},
```
La declaración completa está en [`formats/zip.lun`](../formats/zip.lun):
`find_last` localiza el final, y los offsets `@` saltan al directorio y a cada
cabecera local.

---

## 5. `format` bidireccional

Una misma declaración lee y escribe. El compilador rechaza un `format` que no
sepa invertir.

### 5.1 Leyes
1. `decode(encode(v)) == v` para todo valor que `encode` acepte.
2. `encode(decode(b)) == b` **no** está garantizado: la escritura es canónica.
   Para conservar todo lo que no se toca existe la edición (§5.4).

### 5.2 Campos derivados
Al escribir, el usuario no asigna lo que se deduce de otros campos:

| En la declaración | Al escribir |
| :--- | :--- |
| `name: [name_len]u8` | `name_len` = longitud de `name` |
| `[n - 2]u8`, `[n * 4]u8` | `n` se despeja (`+`, `-`, `*` por constante) |
| `== valor` | se escribe el valor |
| `chunk` | `len` y el tag se calculan |
| `verify CRC32` | se calcula y se rellena después de los datos |
| `x @off: T` | se coloca `T` y se rellena `off` |
| `derive expr` | se calcula; al leer se comprueba |

```lunitte
uncomp_size: u32le derive len(payload),
```

Si dos usos piden valores distintos para el mismo campo, escribir falla. Una
expresión que no se puede despejar exige `derive`, o el `format` no compila.

En `repeat … until`, al escribir se comprueba que solo el último elemento cumpla
la condición.

### 5.3 Construcciones nuevas

```lunitte
// Variantes: al escribir, el tag sale de la variante elegida.
body: match kind {
    b"fmt " -> WaveFormat,
    _       -> [size]u8,
},

payload: [comp_size]u8 via Deflate,      // sub-archivo transformado por un codec
data @self + entry_offset: [size]u8,     // relativo al struct que lo contiene
eocd @find_last(b"PK\x05\x06"): Eocd,    // búsqueda desde el final
children: repeat Box until end,          // recursión

format Jar extends Zip { ... }           // hereda layout; añade restricciones y
                                         // `meta`; solo sustituye campos `open`
```

Con `via`, `len(payload)` es el tamaño decodificado y `comp_size` el codificado.
Los codecs son `Deflate`, `Zlib`, un `format` (que consume exactamente esos
bytes) o un tipo del usuario que implemente `Codec<T>`.

```lunitte
flags: bits lsb { encrypted: u1, options: u7 },   // suman bytes completos
require { layout.size > 3 }                       // condiciones sobre lo leído
```

* El nombre de otro `format` sirve como tipo de campo, también si viene de `use`.
* `name: value expr` es un campo calculado: no lee bytes. Con `match` permite
  que un valor salga de un sitio u otro (ZIP64).
* `remaining` son los bytes que quedan en la región actual; `find(lista, cond)`
  devuelve el primer elemento que cumple `cond`; `lista[i]` indexa.
* De un `match` solo son accesibles los campos comunes a todas sus ramas.
* `until end` llena la región actual (el archivo, o los bytes de un `via`).

### 5.3.1 Límites
Leer un archivo hostil está acotado: 64 niveles de anidamiento, 4 000 000 de
valores y 256 MiB descomprimidos. Superarlos es un error estructural.

Lo que dan `inspect` y un cursor es del programa, con todos sus bytes: un
archivo que no cabe así en memoria se lee con `stream`, un cursor o
`binary()[a..b]`, o deja sus campos grandes donde están con `@lazy`. Un archivo que cambia mientras se lee es
`IoError::ConcurrentModification`: se comprueba al volver a leerlo, al terminar
`inspect` y antes de cada lectura de un cursor.

### 5.3.2 Campos `@lazy`

`@lazy data: [size]u8` recorre el campo sin leerlo; su valor es un `Binary` que
es ese tramo del archivo, con `len`, `[a..b]`, `cursor` y `stream`. Sus
posiciones empiezan en 0.

* `len` se conoce sin leer el archivo.
* `verify` lo cubre como a cualquier campo, leyéndolo sin conservarlo.
* Si el archivo cambió desde que se leyó el tramo, leerlo es
  `IoError::ConcurrentModification`; si se cerró, `IoError::ClosedResource`.
* Solo vale para `[n]u8`: los bytes de `via` no están en el archivo. Leer un
  campo `@lazy` de la entrada de un codec detiene el programa.

### 5.4 Operaciones

| Operación | Efecto | Capacidad |
| :--- | :--- | :--- |
| `inspect file using Png` | Valor tipado, solo lectura (garantías de LANGUAGE_SPEC §4) | `cap::read` |
| `Png::write(path, value)` | Archivo nuevo, forma canónica | `cap::write` |
| `File::edit(path, Png)` … `commit()` | Cambia campos y conserva el resto, incluidos huecos y bytes finales | `cap::read`, `cap::write` |

```lunitte
let mut edit = try File::edit(path, Png);
edit.ihdr.data.width = 640;      // los CRC afectados se recalculan
try edit.commit();
```

Escribir y editar usan un archivo temporal y `rename`: o queda el resultado
completo o queda el original.
