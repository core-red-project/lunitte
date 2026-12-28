# Lunitte Runtime Specification (v0.1 Draft)

> **Propósito:** Definir la familia de 10 abstracciones nativas, el ciclo de vida/ownership de recursos, el modelo de errores y el contrato agnóstico `HostAdapter` para ejecutar Lunitte en Native OS, Web y Custom Hosts.

---

## 1. Las 10 Abstracciones Nativas

| Tipo | Responsabilidad | Ownership / Lifecycle |
| :--- | :--- | :--- |
| `File` | Recurso de archivo físico o virtual | Recurso con dueño (`close()` explícito o `defer`). |
| `Binary` | Secuencia de bytes direccionable | Prestado o ligado al `File`/`ArchiveEntry` origen. |
| `ByteView` | Vista inmutable zero-copy de una región | Referencia gestionada. Usarla tras cerrar el recurso es un error. |
| `Stream` | Flujo incremental de bytes | Consume chunks bajo demanda; ligado al `File` origen. |
| `Directory` | Colección jerárquica de recursos | Recurso con dueño; `walk()` respeta `cap::read`. |
| `Archive` | Contenedor de recursos (ZIP, TAR, etc.) | Recurso con dueño; sus `entry` no sobreviven al cierre del `Archive`. |
| `Format` | Descripción declarativa de un formato | Inmutable, registrado en el Format Registry. |
| `Metadata` | Información estructural/asociada extraída | Valor independiente (puede sobrevivir al recurso). |
| `Signature` | Identidad estructural detectada | Valor independiente; soporta `.matches(...)`. |
| `Encoding` | Representación textual (`Hex`, `Utf8`, `Base64`) | Tipo de valor / estrategia de codificación. |

---

## 2. Separación de Conceptos

El runtime prohíbe colapsar estas tres dimensiones:
1. **File Identity:** Qué formato aparenta tener (`Signature`, extensión, MIME).
2. **File Structure:** Si sus bytes cumplen el `layout` y checksums de un `Format`.
3. **File Content:** Los datos y `Metadata` extraídos.

Un archivo puede tener `identity.matches(Png) == true` y `structure.ok == false`.

---

## 3. Contrato `HostAdapter` (Agnóstico de Plataforma)

La especificación de Lunitte **no conoce** `std::fs`, POSIX, Win32 ni Web File APIs. Todo acceso externo pasa por el contrato `HostAdapter`:

```rust
// Representación conceptual del contrato que implementa cada host:
pub trait HostAdapter {
    fn open(&mut self, path: &Path, mode: OpenMode, caps: &CapSet) -> Result<ResourceId, IoError>;
    fn read_at(&mut self, id: ResourceId, offset: Offset, buf: &mut [u8]) -> Result<ByteCount, IoError>;
    fn write_all_at(&mut self, id: ResourceId, offset: Offset, data: &[u8]) -> Result<(), IoError>;
    fn flush(&mut self, id: ResourceId) -> Result<(), IoError>;
    fn close(&mut self, id: ResourceId) -> Result<(), IoError>;
    fn stat(&self, id: ResourceId) -> Result<ResourceStat, IoError>;
    fn list_dir(&self, path: &Path, caps: &CapSet) -> Result<Vec<DirEntry>, IoError>;
}
```

### Adaptadores Previstos
1. **`lunitte-host-native`:** Implementa `HostAdapter` sobre el filesystem del sistema operativo.
2. **`lunitte-host-wasm`:** Implementa `HostAdapter` sobre Web `File` / `Blob.slice()` / OPFS vía imports de WASM.
3. **`lunitte-host-memory` (Testing / Custom):** Implementa `HostAdapter` sobre un VFS en memoria para pruebas deterministas y embebido.

---

## 4. Taxonomía de Errores Tipados

* **`IoError`:** `NotFound`, `PermissionDenied`, `UnexpectedEof`, `ConcurrentModification`, `ClosedResource`, `Corrupted` (una entrada o un archivo comprimido no coincide con su tamaño o CRC32), `Other(String)`.
* **`BoundsError`:** `OutOfRange { offset, requested, available }`.
* **`ParseError`:** `UnexpectedTag`, `InvalidLength`, `TruncatedStructure`.
* **`IntegrityError`:** `ChecksumMismatch { expected, actual }`.
* **`CapabilityError`:** `MissingReadCap(Path)`, `MissingWriteCap(Path)`.

---

## 5. Memoria y referencias

* Recolector de basura generacional y preciso; el bytecode incluye barreras de
  escritura desde su primera versión.
* Las instancias de `class` son referencias. `&T` y `&mut T` apuntan a valores,
  se pueden guardar y devolver, y el recolector los mantiene vivos.
* El recolector libera memoria, **no cierra recursos**: `File`, `Directory` y
  `Archive` se cierran con `defer` o `close()`. Usar una vista de un recurso
  cerrado produce `IoError::ClosedResource`.
* El recolector vive en un crate propio (`lunitte-gc`). Los objetos se alcanzan
  mediante identificadores a una tabla, nunca punteros: no necesita `unsafe`, y
  un identificador ya recolectado no puede leer otro objeto.

---

## 6. Ejecución

* `lunitte run <archivo> [args...]` compila a bytecode y ejecuta `main`, que no
  devuelve valor y recibe nada o los argumentos (`[]Path` o `[]str`).
* Las capacidades del programa son las que declara el `with` de `main`, sobre
  los argumentos recibidos. El host no abre nada fuera de ellas.
* **Error:** valor de un `enum`, declarado con `!`. Si sale de `main`, el proceso
  termina con código 1.
* **Trampa:** desbordamiento, división por cero, índice fuera de rango o
  profundidad de llamadas (10 000). No se puede capturar; termina con código 2 e
  indica `archivo:línea:columna`. Antes de salir se ejecutan los `defer`
  pendientes, de dentro hacia fuera; el host libera los recursos que queden.
* `write_all_at` sobrescribe bytes existentes; escribir más allá del final es
  `BoundsError`. Cambiar el tamaño de un archivo corresponde a `format`.
* `Directory::walk()` y `list_dir` no siguen enlaces simbólicos y omiten todo lo
  que no sea archivo o directorio.

### 6.1 Ejecutables
`lunitte build <archivo|directorio> [-o <salida>]` produce un ejecutable de la
máquina en la que corre. Se comporta como `lunitte run`: mismos permisos,
salida, mensajes, códigos de salida, trampas y `defer`.

* Se compila a código de la máquina una función sin `!`, `with`, genéricos ni
  `self` (incluida `main` sin parámetros) cuyos parámetros son enteros de hasta
  64 bits, `bool` o `[]u8`, que devuelve un entero, `bool` o nada, y cuyo cuerpo
  solo usa esos tipos y listas de ellos creadas en la propia función. El resto
  se interpreta.
* También se compilan los `struct` sin genéricos de hasta 16 campos enteros o
  `bool`, sus métodos y las funciones que los reciben o devuelven. El código
  interpretado no llama a la versión compilada de una función con un `struct`
  en su firma.
* Una lista o `[]u8` compilada pertenece a la función que la crea: no puede
  devolverse, guardarse en otro valor ni modificarse a través de otro nombre.
  Si lo necesita, la función se interpreta.
* El ejecutable lleva sus fuentes; no necesita los archivos `.lun`.
* Enlazar usa el compilador de C del sistema (`cc`, o `CC`) y la biblioteca del
  runtime que acompaña a `lunitte` (o `LUNITTE_RT`).
