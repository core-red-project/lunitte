# Lunitte Runtime Specification (v0.1 Draft)

> **Propósito:** Definir la familia de 10 abstracciones nativas, el ciclo de vida/ownership de recursos, el modelo de errores y el contrato agnóstico `HostAdapter` para ejecutar Lunitte en Native OS, Web y Custom Hosts.

---

## 1. Las 10 Abstracciones Nativas

| Tipo | Responsabilidad | Ownership / Lifecycle |
| :--- | :--- | :--- |
| `File` | Recurso de archivo físico o virtual | Recurso con dueño (`close()` explícito o `defer`). |
| `Binary` | Secuencia de bytes direccionable | Prestado o ligado al `File`/`ArchiveEntry` origen. |
| `ByteView` | Vista inmutable zero-copy de una región | Prestado (`lifetime <=` recurso padre). No sobrevive al cierre. |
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

* **`IoError`:** `NotFound`, `PermissionDenied`, `UnexpectedEof`, `ConcurrentModification`, `ClosedResource`, `Other(String)`.
* **`BoundsError`:** `OutOfRange { offset, requested, available }`.
* **`ParseError`:** `UnexpectedTag`, `InvalidLength`, `TruncatedStructure`.
* **`IntegrityError`:** `ChecksumMismatch { expected, actual }`.
* **`CapabilityError`:** `MissingReadCap(Path)`, `MissingWriteCap(Path)`.
