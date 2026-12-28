# Lunitte Language Specification (v0.1 Draft)

> **Propósito:** Definir la gramática base, modelo léxico, expresiones, sistema de errores, capacidades y garantías de inspección de **Lunitte** (modelo híbrido: declarativo para formatos e inspecciones, imperativo para control y mutaciones).

---

## 1. Filosofía y Modelo Híbrido

Lunitte separa el código en dos planos complementarios:
1. **Plano Declarativo (`format`, `inspect`):** Describe *qué* es un recurso binario (identidad, estructura, metadatos, checksums) y *qué* se desea inspeccionar. El runtime decide la estrategia de lectura (perezosa, incremental, con caché).
2. **Plano Imperativo (`fn`, `let`, `for`, `match`, `defer`):** Controla el ciclo de vida de recursos, cursores binarios, transformaciones y mutaciones acotadas por capacidades.

---

## 2. Tokens y Palabras Reservadas

### Keywords
* **Declarativas:** `format`, `sig`, `layout`, `meta`, `struct`, `chunk`, `repeat`, `as`, `until`, `verify`, `covers`, `inspect`, `using`.
* **Imperativas y control:** `fn`, `let`, `mut`, `return`, `match`, `if`, `else`, `for`, `in`, `try`, `defer`, `with`, `emit`.
* **Tipos / literales:** `true`, `false`, `void`, `str`, `bool`, `u8`, `i8`, `u16le`, `u16be`, `i16le`, `i16be`, `u32le`, `u32be`, `i32le`, `i32be`, `u64le`, `u64be`, `i64le`, `i64be`, `f32le`, `f32be`, `f64le`, `f64be`, `Offset`, `Length`, `ByteCount`.

### Literales y Operadores Clave
* **Literales binarios:** `b"..."` (soporta escapes `\xHH`, `\r`, `\n`, `\t`, `\0`, `\\`, `\"`).
* **Posicionamiento binario:** `@<offset>` (ej. `@0`, `@8`, `@header.e_shoff`).
* **Resolución de miembros/namespaces:** `::` (ej. `File::open`, `cap::read`, `Encoding::Hex`).
* **Rangos / slicing:** `a..b` (exclusivo), `a..=b` (inclusivo).
* **Propagación de errores:** `!` en firma de función, `try` en expresiones e iteraciones.

---

## 3. Funciones, Capacidades y Manejo de Errores

### 3.1 Firma de Funciones
```lunitte
fn name(param: Type, ...) -> ReturnType ! ErrorA, ErrorB
    with cap::read(path), cap::write(path)
{
    ...
}
```
* **`! ErrorA, ErrorB`:** Declara el conjunto explícito de errores propagables por la función. No existen excepciones ocultas.
* **`try expr`:** Evalúa `expr`; si produce un error contenido en la lista `!` de la función actual, retorna inmediatamente propagando ese error al llamador.
* **`for item in try stream`:** Propaga errores producidos al avanzar el iterador incremental del stream.
* **`with cap::...`:** Declara las capacidades requeridas en tiempo de ejecución/compilación. Una función sin `cap::write(...)` no puede abrir recursos en modo escritura ni invocar funciones que requieran `cap::write`.

### 3.2 `defer` y Cierre Explícito
* `defer expr;` ejecuta `expr` al salir del scope actual en orden LIFO (tanto en retorno normal como en propagación por `try`).
* `defer file.close();` garantiza la liberación del descriptor/recurso ignorando errores de cierre.
* Cuando el programa necesita observar y manejar un error de cierre/flush, debe usar `try file.close();` explícitamente antes de salir del scope.

---

## 4. Garantías Formales de `inspect`

La expresión `inspect <resource> { ... }` produce un reporte tipado y **debe cumplir las siguientes 6 garantías**:
1. **Reutilización:** Consultas equivalentes dentro del mismo bloque `inspect` reutilizan resultados ya calculados.
2. **Demanda (Lazy):** Solo se leen las regiones necesarias para resolver los campos solicitados.
3. **Caché de regiones:** Los rangos de bytes ya leídos durante el bloque pueden mantenerse en caché mientras dura la inspección.
4. **Independencia de capas:** La validación estructural (`structure`) nunca se asume a partir de la identidad (`identity`), ni viceversa.
5. **Solo lectura:** `inspect` es estrictamente inmutable; no puede modificar el recurso inspeccionado.
6. **Política de consistencia:** Si el recurso subyacente cambia (tamaño, mtime o generación) durante la ejecución de un `inspect`, el runtime debe abortar la inspección con `IoError::ConcurrentModification` (o operar sobre un snapshot consistente si el host lo provee), evitando mezclar identidad de una versión con estructura de otra.

---

## 5. Gramática EBNF Resumida (v0.1)

```ebnf
program        := (format_decl | fn_decl | struct_decl)*
format_decl    := "format" IDENT "{" format_body "}"
format_body    := (meta_kv | sig_block | layout_block | meta_block)*
sig_block      := "sig" ("@" expr)? "{" expr ("," expr)* ","? "}"
layout_block   := "layout" ("@" expr)? "{" layout_field* "}"
layout_field   := IDENT ("@" expr)? ":" field_spec ("==" expr)? ","?
field_spec     := "chunk" expr? ("as" IDENT)? "{" field_spec_body "}" ("until" expr)?
                | "repeat" field_spec ("as" IDENT)? "until" expr
                | "struct" "{" layout_field* "}"
                | "[" expr "]" field_spec
                | type_expr ("verify" IDENT "{" "covers" ":" expr "}")?

fn_decl        := "fn" IDENT "(" params? ")" "->" type_expr error_spec? cap_spec? block
error_spec     := "!" type_expr ("," type_expr)*
cap_spec       := "with" cap_expr ("," cap_expr)*
```
