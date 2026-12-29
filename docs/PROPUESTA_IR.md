# Propuesta: IR tipado, un solo modelo de memoria y código nativo completo

Documento temporal. Cuando se apruebe y se implemente, lo que quede pasa a
`spec/` y este archivo se borra.

## El problema

```
hoy:      AST ──► bytecode sin tipos ──► VM (valores con etiqueta, montón de enums de Rust)
                          └──► build: vuelve a deducir los tipos; lo que no logra, lo interpreta

propuesta: AST ──► verificador (todo con tipo) ──► IR tipado ──┬──► VM
                                                             └──► Cranelift (build)
                                     un solo montón de memoria plana
```

## 1. El verificador tiene que saberlo todo

Hoy usa un tipo `Unknown` que acepta cualquier cosa; así pasó el error del
`for`. Regla nueva: un programa que pasa `check` tiene un tipo concreto en cada
expresión. `Unknown` queda solo para no repetir errores ya reportados.

Riesgo: pueden aparecer más programas mal tipados que hoy se aceptan.

## 2. IR tipado

* Funciones hechas de bloques básicos sobre registros con tipo. Cada operación
  dice su anchura: `add.u64`, `load.u8`, `field 8`.
* Los genéricos se monomorfizan (una copia por cada tipo usado, como Rust).
* Las interfaces usadas como valor llaman por tabla de métodos.
* La VM ejecuta el IR; `fuse.rs` y la deducción de tipos de `scalar.rs` se
  eliminan.

Costo: se reescriben el compilador a bytecode, el ciclo de la VM y el backend
nativo (unas 5,500 líneas actuales). `natives.rs` cambia la forma de leer y
crear valores.

## 4. `struct` sin copias innecesarias

Los parámetros y `self` por valor ya son inmutables en el lenguaje. Por tanto:

* Un `struct` se guarda en línea (campos seguidos), no como objeto aparte.
* Al pasarlo desde una variable a la que nadie tiene `&`, se pasa su dirección.
* Se copia al ligarlo a `let mut`, guardarlo, devolverlo o si puede cambiar
  durante la llamada.

El significado no cambia: sigue siendo un valor.

**Decisión tuya:** un `struct` en línea no puede contenerse a sí mismo
(`struct Node { left: Node? }` tendría tamaño infinito). Propongo que sea un
error y que los árboles usen `class`, como Rust obliga a usar `Box`.

## 3. Un montón que el código nativo pueda leer

Hoy los objetos son enums de Rust, cuya forma en memoria no está garantizada.
Ninguna de las dos opciones funciona sobre eso: hay que cambiar el montón a
objetos planos (cabecera y campos en posiciones fijas).

| | A. Código generado | B. Runtime en Rust con `unsafe` |
|---|---|---|
| Leer y escribir campos | instrucciones directas | instrucciones directas en `build`; punteros crudos en la VM |
| Recolector | en Rust seguro | en Rust con punteros |
| `unsafe` en Rust | ninguno | en el montón y el recolector |
| Quién responde por la memoria | el generador de código | el generador de código y el runtime |

Recomiendo **A**: el montón son bloques de `Cell<u64>`. Rust los lee con
índices comprobados y entrega la dirección de cada bloque al código nativo. El
recolector encuentra las referencias vivas del código nativo porque este las
anota en una pila paralela antes de cada reserva.

`T?` sobre una referencia usa el cero como `None`, sin reservar nada.

## Sobre `unsafe`

No apaga ninguna comprobación: solo habilita cinco operaciones que el
compilador no puede verificar. El costo es que su corrección queda a nuestro
cargo. El código que genera `build` ya está en esa situación.

Para 1 a 4 no hace falta. Hace falta para una cosa distinta: un **JIT** en
`run` (saltar a código recién generado). Con un bloque `unsafe` en un crate
propio, `run` podría ir tan rápido como `build`.

**Decisión tuya:** propongo conservar la VM, porque WASM está en el MVP y ahí
no hay JIT de Cranelift, y decidir el JIT al final con mediciones.

## Orden

Cada etapa termina con `just check`, los benchmarks y, donde cambia la
ejecución, la comparación de salidas contra la VM actual.

1. Verificador sin huecos.
2. IR y monomorfización, con la VM nueva junto a la actual hasta que coincidan.
3. Montón plano y recolector; `struct` en línea; `T?` sin reserva.
4. `build` desde el IR: todo el programa nativo, sin intérprete ni fuentes
   dentro del ejecutable.
5. JIT, si se aprueba.

De los tres arreglos pequeños, el de las comprobaciones de desbordamiento se
aplica antes de la etapa 1 (es barato y está medido); `T?` y `for` sobre bytes
quedan resueltos por las etapas 2 y 3.

## Estado

`lunitte run --ir` y `lunitte build --ir` usan el camino nuevo. `run` y `build`
sin `--ir` siguen usando el anterior.

**Cubierto** (la VM nueva y el binario dan la misma salida que la VM actual, con
el recolector forzado en cada reserva; `crates/lunitte-cli/tests/ir.rs`):
`bool`, enteros de hasta 64 bits, `f32` / `f64`, `str` y `[]u8` (literales,
comparar, emitir), listas, tuplas, `struct`, `class` con herencia y llamadas
virtuales, interfaces implementadas por clases, genéricos, `T?`, `enum`,
`match`, ciclos, métodos, `!` / `try` / `Ok` / `Err`, `defer` (también ante
trampas), argumentos y capacidades de `main`, `File` (abrir, leer rangos y por
partes, escribir, vaciar, cerrar), `Cursor` (`read`, `peek`, `seek`, `skip`,
`align`), `format` leído por un cursor, `inspect file using F`, `matches`,
trampas. El motor de formatos es el mismo que usa la VM actual.

**Falta**: `inspect` por capas (`identity` / `structure` / `meta`), leer con un
cursor un `format` que tiene `meta`, codecs escritos en Lunitte, `Directory`,
archivos ZIP, `Digest`, reflexión y anotaciones, referencias a valores, rangos
fuera de `Binary`, `+` de textos, comparar `struct`, `enum` u opcionales, patrones
anidados, enteros y decimales de 128 bits, `struct` usados como interfaz,
módulos (sin probar).

**Diferencias con lo propuesto**: el montón lo administra el runtime en Rust
(sin `unsafe`); el código generado lee y escribe los campos directamente, pero
reserva, registra raíces y opera archivos llamando al runtime. `struct` se pasa
siempre por palabras, también cuando es grande. `super` solo sirve con un nivel
de herencia. Un ejecutable lleva el texto de sus `format` (no el resto de las
fuentes) y lo analiza al arrancar. Los bytes grandes que lee un `format` se
copian enteros. En un programa con `defer`, cada llamada consulta si hubo una
trampa. Los `File` y los `Cursor` no los libera el
recolector: viven hasta que termina el programa.

**Para sustituir el camino anterior** falta lo de la lista, y entonces se borran
el compilador a bytecode, `fuse.rs`, `scalar.rs`, `natives.rs` y `lunitte-gc`.
