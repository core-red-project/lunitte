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
* **Enteros:** decimales, `0x`, `0o` y `0b`, con `_` entre dígitos (`1_000`).
* **Cadenas:** `"..."`, siempre UTF-8; admiten los escapes de abajo y `\u{…}`.
  Un `\xHH` que no forme UTF-8 es un error: para bytes está `b"..."`.
* **Nombres:** letras ASCII, dígitos y `_`, sin empezar por dígito.
* **Comentarios:** `//` hasta el fin de línea.
* **Literales binarios:** `b"..."` (soporta escapes `\xHH`, `\r`, `\n`, `\t`, `\0`, `\\`, `\"`).
* **Posicionamiento binario:** `@<offset>` (ej. `@0`, `@8`, `@header.e_shoff`).
* **Resolución de miembros/namespaces:** `::` (ej. `File::open`, `cap::read`, `Encoding::Hex`).
* **Rangos / slicing:** `a..b` (exclusivo), `a..=b` (inclusivo).
* **Propagación de errores:** `!` en firma de función, `try` en expresiones e iteraciones.
* **Literal de `struct` o `class`:** `Nombre { campo: valor }`. Justo antes de un
  bloque (la condición de `if` o `while`, lo recorrido por `for`, lo comparado
  por `match`, la cláusula `with`) una `{` abre el bloque; ahí el literal se
  escribe entre paréntesis.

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
* Los argumentos de `expr` se evalúan al salir del scope, no al registrar el
  `defer`.
* `defer` puede ser una sentencia de un bloque o la rama completa de un `match`;
  en una rama, se ejecuta al salir de esa rama.
* Los `defer` pendientes también se ejecutan ante una trampa. Si uno de ellos
  falla, se abandona y siguen los demás; se informa la primera trampa.
* `defer file.close();` garantiza la liberación del descriptor/recurso ignorando errores de cierre.
* Cuando el programa necesita observar y manejar un error de cierre/flush, debe usar `try file.close();` explícitamente antes de salir del scope.

---

## 4. Garantías Formales de `inspect`

La expresión `inspect <resource> { ... }` produce un reporte tipado y **debe cumplir las siguientes 6 garantías**:
1. **Reutilización:** Consultas equivalentes dentro del mismo bloque `inspect` reutilizan resultados ya calculados.
2. **Demanda (Lazy):** Solo se leen las regiones necesarias para resolver los campos solicitados.
3. **Caché de regiones:** Los rangos de bytes ya leídos durante el bloque pueden mantenerse en caché mientras dura la inspección.
4. **Independencia de capas:** La validación estructural (`structure`) nunca se asume a partir de la identidad (`identity`), ni viceversa. Una clave de `meta` que no se puede calcular queda como error de esa clave, sin invalidar `identity`, `structure` ni las demás claves.
5. **Solo lectura:** `inspect` es estrictamente inmutable; no puede modificar el recurso inspeccionado.
6. **Política de consistencia:** Si el recurso subyacente cambia (tamaño, mtime o generación) durante la ejecución de un `inspect`, el runtime debe abortar la inspección con `IoError::ConcurrentModification` (o operar sobre un snapshot consistente si el host lo provee), evitando mezclar identidad de una versión con estructura de otra.

---

## 5. Gramática EBNF Resumida (v0.1)

```ebnf
program        := (annotation* declaration)*
declaration    := format_decl | fn_decl | struct_decl | class_decl | enum_decl
                | interface_decl | impl_decl | use_decl | annotation_decl
struct_decl    := "struct" IDENT generics? "{" (annotation* IDENT ":" type_expr ","?)* "}"
class_decl     := ("open" | "abstract")? "class" IDENT generics?
                  ("extends" type_expr)? ("implements" types)? "{" member* "}"
member         := annotation* ("pub" | "protected")?
                  ("let" "mut"? IDENT ":" type_expr ";" | ("open" | "abstract")? fn_decl)
enum_decl      := "enum" IDENT generics? "{" (annotation* IDENT ("(" types ")")? ","?)* "}"
interface_decl := "interface" IDENT generics? ("extends" types)? "{" fn_decl* "}"
impl_decl      := "impl" generics? (type_expr "for")? type_expr "{" fn_decl* "}"
use_decl       := "use" path (("as" IDENT)? | "::" "{" item ("," item)* "}") ";"
item           := IDENT ("as" IDENT)?
annotation_decl:= "annotation" IDENT ("(" (ann_param ("," ann_param)*)? ")")? ";"
ann_param      := IDENT ":" type_expr ("=" literal)?
annotation     := "@" IDENT ("(" (ann_arg ("," ann_arg)* ","?)? ")")?
ann_arg        := (IDENT ":")? expr
params         := annotation* IDENT ":" type_expr ("," annotation* IDENT ":" type_expr)*
generics       := "<" IDENT (":" type_expr ("+" type_expr)*)? ("," ...)* ">"
format_decl    := "format" IDENT ("extends" IDENT)? "{" format_body "}"
format_body    := (meta_kv | sig_block | layout_block | meta_block | require_block)*
require_block  := "require" "{" expr ("," expr)* ","? "}"
sig_block      := "sig" ("@" expr)? "{" expr ("," expr)* ","? "}"
layout_block   := "layout" ("@" expr)? "{" layout_field* "}"
layout_field   := annotation* "open"? IDENT ("@" expr)? ":" field_spec
                  ("==" expr)? ("derive" expr)? ","?
field_spec     := base_spec ("via" IDENT)?
base_spec      := "value" expr
                | "bits" ("msb" | "lsb")? "{" (IDENT ":" "u" INT ","?)* "}"
                | "match" expr "{" ((expr | "_") "->" field_spec ","?)* "}"
                | "chunk" expr? ("as" IDENT)? "{" field_spec_body "}" ("until" expr)?
                | "repeat" field_spec ("as" IDENT)? "until" (expr | "end")
                | "struct" "{" layout_field* "}"
                | "[" expr "]" field_spec
                | type_expr ("verify" IDENT "{" "covers" ":" expr "}")?

fn_decl        := "fn" IDENT generics? "(" (receiver ","?)? params? ")" ("->" type_expr)?
                  error_spec? cap_spec? (block | ";")
receiver       := "self" | "&" "self" | "&" "mut" "self"
error_spec     := "!" type_expr ("," type_expr)*
cap_spec       := "with" cap_expr ("," cap_expr)*
```

---

## 6. Tipos y objetos

| Construcción | Semántica | Uso |
| :--- | :--- | :--- |
| `struct` | Valor, sin herencia, layout predecible | Cabeceras, registros, datos densos |
| `class` | Referencia, herencia simple, varias interfaces | Tipos de archivo, recursos, entidades |
| `interface` | Contrato, con métodos por defecto | Capacidades transversales |
| `enum` | Variantes con datos, `match` exhaustivo | Resultados y alternativas |

* Clases y métodos son cerrados salvo que se marquen `open`. Existen `abstract`,
  `protected`, `super` y `@override` (obligatorio).
* Un `format` es un tipo. `inspect file using Png` devuelve `Png ! FormatError, IoError`.
* Un `struct` no puede contenerse a sí mismo, ni a través de `T?` u otro
  `struct`: su tamaño sería infinito. Las estructuras recursivas son `class`.
* `impl Tipo { }` añade métodos a un `struct`; `impl Interfaz for Tipo { }` lo adapta.
* Genéricos: `fn max<T: Ord>(a: T, b: T) -> T`. Opcionales: `T?`; no hay `null` implícito.
* El tipo de una tupla se escribe `(A, B)`. Unos paréntesis con un solo tipo
  agrupan: `[]u8?` es una lista de opcionales y `([]u8)?` una lista opcional.
  * Un límite es una interfaz, con sus argumentos: `X: Show<T>` exige que `X`
    implemente `Show<T>` y puede decidir `T`. Se comprueba donde se crea un valor,
    donde se llama a la función y en cada tipo escrito (`Box<u8>?` incluido).
  * El código genérico se compila una vez por conjunto de tipos. Es un error que
    una cadena de llamadas o de valores vuelva a su origen con un tipo mayor
    (`fn f<T>(x: T) { f([x]); }`).
  * `Eq` es del lenguaje y no se implementa: todo valor se compara con `==`.
  * `Ord` es `interface Ord { fn compare(&self, other: Self) -> i64; }`. Los
    números y `str` ya lo cumplen; un tipo propio lo implementa y con ello admite
    `<`, `<=`, `>` y `>=`, según el signo de `compare`.
  * Un método con un parámetro `Self` no se puede llamar sobre un valor de tipo
    interfaz, ni esa interfaz sirve de argumento de su propio límite: no se sabe
    de qué tipo es el otro. En una jerarquía, `Self` es la clase más alta que
    implementa la interfaz.
  * La inferencia no depende del orden: los literales sin tipo y `None` toman el
    que decidan los demás argumentos (`pick(1, x)` es como `pick(x, 1)`).
* `==` compara contenido y `===` identidad. `==` no tiene límite de profundidad
  y termina sobre datos con ciclos: dos valores son iguales si ningún camino
  desde ellos llega a algo distinto.
* `emit` no admite, ni dentro de otro valor, un resultado sin manejar.
* Lo que un cursor lee de un `format` con `meta` no tiene `meta`: no puede
  guardarse donde se guarda lo que da `inspect`.
* Las firmas se declaran; dentro de una función los tipos se infieren.
* No hay conversiones implícitas (`as`). El desbordamiento aritmético es un error.
* Módulos: un archivo es un módulo. Ver §6.1.

### 6.1 Módulos y visibilidad
* **Raíz del proyecto:** el directorio más cercano, hacia arriba, que tenga un
  archivo `lunitte.toml`; sin él, el directorio del archivo que se ejecuta.
* El manifiesto puede nombrar el proyecto y su archivo de entrada; un directorio
  con manifiesto se puede usar donde se pide un archivo (`lunitte run .`):

  ```toml
  [project]
  name = "audio"          # por omisión, el nombre del directorio
  entry = "src/main.lun"  # por omisión, main.lun
  ```
* **Dependencias:** otros proyectos con su propio `lunitte.toml`, en una carpeta o
  en un repositorio git (a lo sumo uno de `rev`, `tag` o `branch`):

  ```toml
  [dependencies]
  audio = { path = "../audio" }
  riff = { git = "https://example.com/riff.git", tag = "v1" }
  ```

  El nombre de la dependencia es el primer segmento de sus módulos y es único en
  todo el programa: `use audio::Wave;` lee su archivo de entrada y
  `use audio::wav::Wave;` su `wav.lun`. Dentro de un paquete, `use` es relativo a
  él y solo ve las dependencias que declara. Un módulo y una dependencia no pueden
  llamarse igual.
* `lunitte fetch` descarga lo que falta y fija cada commit en `lunitte.lock`;
  `lunitte update` los mueve. Ningún otro comando usa la red. Lo descargado queda
  en `LUNITTE_HOME` (por omisión `~/.lunitte`), sin ejecutar hooks ni crear
  enlaces simbólicos, y un paquete descargado no puede depender de una carpeta
  fuera de él.
* `use audio::wav::Wave;` carga `audio/wav.lun` desde la raíz y trae el nombre
  `Wave`. `use audio::wav::{Wave, Riff};` trae varios.
* `use audio::wav;` trae el módulo: se usa como `wav::parse()`, `wav::Wave` o
  `wav::Wave { … }`, y sirve también para cargar sus `impl`. `use audio::wav as w;`
  le da otro nombre. Sus formatos en `using`, `extends` y `via` se importan por
  nombre. `use std::…` es la biblioteca estándar.
  Los módulos pueden importarse entre sí.
* Cada módulo tiene su propio espacio de nombres: dos archivos pueden declarar
  el mismo nombre. Un nombre de otro módulo se usa solo si se importó, y
  `use a::Header as Cabecera;` lo trae con otro nombre.
* `fn`, `format`, `struct`, `class`, `enum`, `interface` y `annotation` se
  exportan con `pub`; sin él son privados de su módulo.
* Lo que una declaración `pub` muestra (parámetros, retorno, errores, campos y
  variantes) también debe ser `pub`.
* Los campos de un `struct` y los métodos de sus `impl` sin `pub` son visibles
  solo en el módulo que los declara. Los métodos de `impl Interfaz for T` son tan
  visibles como la interfaz.
* Los miembros de una `class` son privados salvo `protected` (subclases) o `pub`.

### 6.2 Errores y opcionales
* Una llamada a una función con `!` se consume con `try` o con `match` sobre
  `Ok(v)` / `Err(e)`.
* Una función falla con `return Err(valor)`, de un tipo listado en su `!`.
* Un `T?` se construye con `Some(v)` o `None`; un `T` se admite donde se espera `T?`.

### 6.3 Operadores

De menor a mayor precedencia:

| Operadores | Operandos |
|---|---|
| `\|\|` | `bool` |
| `&&` | `bool` |
| `==` `!=` `===` `<` `<=` `>` `>=` | según el tipo |
| `..` `..=` | enteros |
| `\|` | enteros del mismo tipo |
| `^` | enteros del mismo tipo |
| `&` | enteros del mismo tipo |
| `<<` `>>` | entero; la cuenta, cualquier entero |
| `+` `-` | numéricos del mismo tipo |
| `*` `/` `%` | numéricos del mismo tipo |
| `as`, luego prefijos `!` `-` `~` `&` `try` | |

* Los operadores de bits actúan al ancho del tipo: `~0` de un `u8` es 255.
* `<<` descarta los bits que salen; no es un desbordamiento.
* `>>` conserva el signo en los tipos con signo.
* Desplazar tantos bits como el ancho del tipo o más, o una cantidad negativa,
  es una trampa.
* `<<` y `>>` se escriben sin espacio entre sus dos signos.
* Dentro de un `format` también valen; ahí las cuentas son de 128 bits y un
  `<<` que pierda bits invalida el valor.

### 6.4 Control
* `if`/`else`, `while`, `for … in`, `break`, `continue` y `match` exhaustivo.
* Un literal entero sin contexto es `i64` en cuanto recibe un nombre (`let`,
  la variable de un `for` o de un patrón). En un rango, el extremo con tipo decide
  el de ambos; `for i: u64 in 0..n` se lo da a los literales.
* Toda expresión de un programa válido tiene un tipo. Si nada lo decide
  (`emit None;`, `emit [];`), hay que anotarlo.

`match` ejecuta el primer brazo cuyo patrón acepta el valor y cuya condición, si
la tiene (`patrón if condición -> …`), se cumple. Debe cubrir todos los valores;
un brazo con condición no cubre ninguno, y un brazo al que no puede llegar ningún
valor produce un aviso.

`match` también es una expresión. Cada brazo da entonces un valor del mismo tipo,
o sale con `return`, `break` o `continue`.

```text
let size = match shape {
    Dot -> 0,
    Box(w, h) if w == h -> w * w,
    Box(w, h) -> w * h,
};
```

| Patrón | Acepta |
|---|---|
| `_` | cualquier valor |
| `nombre` | cualquier valor, y lo nombra |
| `10`, `-1`, `true`, `"a"`, `b"a"` | ese valor |
| `0..10`, `-5..=5` | los enteros del rango |
| `A \| 3..=5` | lo que acepte alguna alternativa; no pueden nombrar nada |
| `Variante(p, …)`, `Enum::Variante` | esa variante, si sus datos encajan |
| `Some(p)`, `None`, `Ok(p)`, `Err(p)` | opcionales y resultados |
| `(p, q)` | una tupla |

Los rangos que juntos cubren todo un entero de hasta 64 bits bastan: no hace
falta `_`. Sobre un `enum`, un opcional o un resultado, un nombre con mayúscula
que no sea una variante es un error, y no un patrón que lo acepta todo.

### 6.5 Capacidades a través de llamadas
* Llamar a una función que declara `with cap::read(p)` exige que el llamador
  declare la capacidad sobre el argumento que pasa como `p`.
* El nombre raíz de una capacidad no se puede reasignar ni redefinir.
* Un método que sobrescribe o implementa otro no puede exigir capacidades que
  el original no exige.
* `File::open` con un modo que no sea literalmente `OpenMode::ReadOnly` exige
  también `cap::write`.

### 6.6 Mutabilidad
* `let` da acceso de solo lectura: asignar campos o llamar a métodos `&mut self`
  exige `let mut`, una referencia `&mut`, o un campo `let mut`.
* Asignar a una referencia `&mut` de un entero, float, `bool`, `str` o `[]u8`
  escribe en lo referido: con `p: &mut u32`, `p = 7;` cambia el original.
  Asignar `&mut x` hace que apunte a otro sitio.
* `&mut data[i]` sobre `[]u8` refiere a ese byte.
* `lista.push(valor)` añade al final de un `[]T` o `[]u8` mutable.

### 6.7 Orden de bytes en código
* Los tipos del código no tienen orden de bytes (`u16`). Solo lo llevan los de
  un `format` y los de `cursor.read::<u16be>()` / `peek`.
* `cursor.read` y `peek` admiten un primitivo, un `format` y `[n]T` de
  cualquiera de ellos, con `n` entero calculado al ejecutar
  (`read::<[count]u16le>()`). Los offsets que declare un `format` leído así son
  relativos a la posición del cursor.

```lunitte
interface Auditable {
    fn audit(&self) -> Report ! FormatError;
}

open class ZipFile implements Auditable {
    protected let file: File;

    open fn audit(&self) -> Report ! FormatError {
        let zip = try inspect self.file using Zip;
        return Report::entries(zip.entries.count());
    }
}

class JarFile extends ZipFile {
    @override
    fn audit(&self) -> Report ! FormatError {
        let base = try super.audit();
        return base.require("META-INF/MANIFEST.MF");
    }
}
```

## 7. Anotaciones y `@`

La posición decide el significado de `@`:

* **Antes** de una declaración, campo, variante o parámetro: anotación
  (`@test`, `@endian(little)`).
* **Después** de `layout`, `sig` o del nombre de un campo: offset (`layout @8`).

El usuario puede declarar anotaciones (`annotation`) y consultarlas por
reflexión. Los argumentos van por posición, y después por nombre; un parámetro
con valor por defecto puede omitirse. Una anotación se escribe una sola vez en
cada sitio.

```text
annotation column(title: str, width: u32 = 8);

struct Size {
    @column("Width") width: u32,
    @column("Height", width: 10) height: u32,
}
```

El compilador define:

| Anotación | Dónde | Efecto |
|---|---|---|
| `@lazy` | campo `[n]u8` de un `layout` | Sus bytes se quedan en el archivo: es un `Binary`. |
| `@override` | método | Obligatoria al redefinir un método heredado. |
| `@test`, `@test(args: [..])` | función | La ejecuta `lunitte test`. |
| `@deprecated("motivo")` | declaración, campo, variante o método | Usarlo produce un aviso, salvo desde algo también obsoleto. |
| `@endian(little\|big)` | `format` | Orden de bytes de los tipos sin sufijo de su `layout`. |
| `@target(field, variant)` | `annotation` | Dónde puede escribirse; sin ella, en cualquier sitio. |
| `@inherited` | `annotation` | Una subclase sin la suya tiene la de su base más cercana. |

Las clases que admite `@target` son `annotation`, `class`, `enum`, `field`,
`format`, `function`, `interface`, `method`, `param`, `struct` y `variant`.

Un argumento es un literal (entero, con signo si el tipo lo admite, `bool` o
`str`) o una lista de ellos para un parámetro `[]T`: `@tags(["a", "b"])`. Un
parámetro `type` recibe el nombre de un tipo declarado, se comprueba que exista y
se lee como `str`: `annotation versioned(previous: type);`. Un parámetro cuyo
tipo es otra anotación recibe una: `@field(limit: @range(min: 1))`, también
dentro de una lista.

`lunitte test <archivo>` compila una vez el programa enlazado y ejecuta cada
`@test` en una máquina virtual propia; con `--native`, compila un solo ejecutable
y ejecuta cada test en un proceso. En los dos casos el que falla no detiene a los
demás.

Un test que lee o escribe archivos los nombra en la anotación y los recibe como
`main`, con los permisos que declare:

```text
@test(args: ["fixtures/tiny.png"])
fn reads_the_header(args: []Path) -> void ! IoError
    with cap::read(args[0])
{ … }
```

Las rutas son relativas al archivo que declara el test y no pueden salir de su
directorio: ni con `..`, ni absolutas, ni a través de un enlace simbólico, que se
comprueba antes de ejecutar el test.

### 7.1 Reflexión

Los argumentos de una anotación se conocen al compilar. `on` y `members` se
resuelven ahí; `of` pregunta al valor por su clase al ejecutar, y el programa
compilado solo lleva las anotaciones que así se consultan. La declaración `annotation since(version: u32);` es también un tipo, con
esos parámetros como campos públicos.

| Llamada | Resultado |
|---|---|
| `since::on(User)` | `since?`: la anotación de la declaración. |
| `since::on(User, "name")` | `since?`: la de un miembro. |
| `since::members(User)` | `[](str, since)`: los miembros anotados. |
| `since::of(value)` | `since?`: la del tipo que el valor tenga al ejecutar. |

`User` es un `struct`, `class`, `enum`, `interface`, `format` o función. Son
miembros los campos, las variantes, los parámetros de una función y los métodos.
Incluyen los heredados (primero) y los de sus `impl`; el que redeclara
una subclase sustituye al heredado.
