# Sección «Aplicaciones» del panel (diseño técnico breve)

**Estado:** aprobado por el usuario el 24-12-2026. **Nada implementado.** Ese mismo día, más tarde, el usuario la adelantó: **se implementa cuando haya revisado los resultados del paso 7.0**, sin esperar a 7b. Las integraciones se reconocen por el nombre del tipo, y esa parte se rehará en 7b. Donde este documento diga «después de 7b», vale esto.

**[Hecho]** = comprobado leyendo el código. Lo demás es propuesta.

## 1. Para qué

Que quien usa el panel sepa qué programas sabe usar Fusion, cuáles ofrece cada equipo de la red y hasta dónde llega cada uno. Hoy eso está repartido: los tipos de trabajo solo aparecen en el formulario de enviar trabajos, y la compilación, en la columna «Qué puede hacer» de Administrar equipos.

**Se da por bueno si:**
- se ve, por equipo, qué ofrece su dueño y en qué estado está, sin que el panel prometa más de lo que Fusion hace;
- se prueba con los tres equipos reales (ASUS, X280 y T410) antes de darlo por terminado.

**Sería un fracaso aunque funcione:**
- que un Worker contara algo que su dueño no ofreció;
- que el panel diera a entender que Fusion reparte cualquier programa;
- que una diferencia de versión se pintara como un error.

**Fuera de este diseño:**
- buscar programas instalados;
- instalar programas desde el panel;
- integraciones añadidas por terceros;
- guardar lo que ofrecen los equipos desconectados.

## 2. Decidido por el usuario (24-12-2026)

1. **Solo lo que el dueño permite.** Cada Worker comunica únicamente los tipos de trabajo y capacidades que su dueño decidió ofrecer. Fusion no busca programas instalados.
2. Se reutiliza lo que ya transmite el protocolo, **sin cambiarlo**.
3. Cuatro niveles distintos por equipo: **anunciado**, **integración**, **comprobado** y **disponible ahora**. Anunciar un programa no garantiza que cualquier trabajo relacionado funcione ahí.
4. Las diferencias de versión **se muestran, pero no se tratan como incompatibilidad**: depende de lo que pida cada trabajo.
5. **Biblioteca:** cada integración tiene una ficha con sus funcionalidades, requisitos, limitaciones y estado de validación.
6. **Solo las tres integraciones reales:** Blender, MPI y compilación de C/C++. Rust/Cargo **no** se presenta como integración.
7. **Programas genéricos:** se explican como tipos de trabajo configurables. No se da a entender que Fusion sepa repartir cualquier aplicación.
8. **Orden:** primero el aislamiento (7.0). Esta sección no adelanta nada que pueda interferir con esa fase.

## 2b. Confirmado al aprobar (24-12-2026)

1. **Orden:** primero la Fase 7, incluidos el aislamiento (7.0) y el paso 7b. Aplicaciones no se adelanta. *(Cambiado por el usuario ese mismo día: va en cuanto revise el paso 7.0, sin esperar a 7b.)*
2. **«Comprobado» de la compilación:** solo si el Master guarda evidencia de compilaciones bien terminadas por equipo, con la versión y la huella del compilador. Si no, no se muestra, y no se toca la base de datos solo para eso. Ver la sección 9: **no la guarda**.
3. **La compilación de C/C++ es una integración propia**, junto a Blender y MPI. Nunca un programa genérico.
4. **Cuatro estados separados:** capacidad conocida (anunciado), integración, validación (comprobado) y disponibilidad actual.
5. **Ampliable:** la implementación no puede depender de que haya exactamente cuatro fichas. Añadir una integración nueva no debe obligar a rediseñar la sección (ver la sección 6).
6. **Seguridad:** Detectadas solo muestra lo que los dueños han permitido compartir.
7. **Alcance:** primera versión de solo lectura. Sin instalaciones, sin cambios en los Workers, sin cambios innecesarios de protocolo y sin ampliar la base de datos.
8. **Validación final en hardware real:** ASUS Master, ThinkPad X280 y ThinkPad T410.

## 3. Menú

Una entrada nueva, «Aplicaciones», debajo de «Ajustes». Se despliega en dos apartados y usa el mismo estilo que el resto del menú (`index.html`, la lista de `data-route`).

```
  ⚙  Ajustes
  ▦  Aplicaciones                 ▾
     ├ Biblioteca de aplicaciones     #/apps/library
     └ Aplicaciones detectadas        #/apps/detected
```

El desplegable se abre solo cuando la ruta está dentro de `#/apps/` y se recuerda abierto en el navegador. Tiene que funcionar con teclado y con lector de pantalla (`aria-expanded`).

## 4. Biblioteca de aplicaciones

Un catálogo **fijo**, escrito en el panel en los dos idiomas, como el resto de textos de `app.js`. No viene de los Workers. Tiene cuatro fichas:

| Ficha | Qué reparte Fusion | Requisitos | Limitaciones (a redactar del ROADMAP) |
|---|---|---|---|
| **Blender** (`fusion render`, adaptador `blender`) | Los fotogramas de una animación, entre Workers | Blender en cada Worker y un tipo `blender-render` con `"adapter": "blender"`. Se ejecuta en caja y sin red | Reparte por fotogramas, no un fotograma entre varios equipos. La escena se revisa, con Blender, en el equipo que lanza la orden antes de enviarla |
| **MPI** (adaptador `mpi`, Alfa 1b) | Los procesos de un programa MPI, en una red privada entre Workers | Open MPI en cada Worker y un tipo con `"adapter": "mpi"` | Las que figuren en el ROADMAP |
| **Compilación de C/C++** (`fusion build`) | Las órdenes de compilación (`cc`, `c++`, `gcc`, `g++`, `clang`, `clang++`) **[Hecho: `MASQUERADE_NAMES`]** | Worker arrancado con `--compile-units` y caja que funcione. El compilador lo empaqueta el Master y se lo manda al Worker | No compila Rust (`rustc`). Enlazar y las demás llamadas al compilador se hacen en el equipo que lanza la compilación **[Hecho: `build.rs`]** |
| **Programa como tipo de trabajo** | Nada por sí solo: cada trabajo es una ejecución del programa tal como lo configuró el dueño. Repartir es dividir uno mismo la tarea en trabajos (por ejemplo `fusion job submit --range … --per …`) | Un tipo en `job-types.json` | Fusion no sabe dividir el programa. La caché solo vale para tipos marcados `cacheable` |

Cada ficha tiene estos apartados:
- **Qué hace:** qué aprovecha Fusion.
- **Qué necesita.**
- **Qué no hace.**
- **Estado de validación:** solo lo probado en hardware real, con fecha y equipos, copiado del ROADMAP. Si algo no está probado, lo dice.
- **En tu red:** un resumen vivo que sale de Detectadas, por ejemplo «2 equipos lo anuncian, 1 comprobado, 2 disponibles ahora». Enlaza a la fila correspondiente de Detectadas.

Bocetos de la vista:

```
 Biblioteca de aplicaciones
 ┌──────────────────────────────┐ ┌──────────────────────────────┐
 │ Blender            Integración│ │ Compilación C/C++  Integración│
 │ Reparte fotogramas            │ │ Reparte órdenes de compilar   │
 │ En tu red: 3 anuncian ·       │ │ En tu red: 2 pueden ·         │
 │ 2 comprobados · 3 disponibles │ │ 2 disponibles                 │
 │                    Ver ficha ›│ │                    Ver ficha ›│
 └──────────────────────────────┘ └──────────────────────────────┘
 ┌──────────────────────────────┐ ┌──────────────────────────────┐
 │ MPI                Integración│ │ Programa como tipo de trabajo │
 │ ...                           │ │ Tú divides la tarea; Fusion   │
 └──────────────────────────────┘ │ ejecuta cada trozo   Cómo ›   │
                                   └──────────────────────────────┘
```

## 5. Aplicaciones detectadas

Una tabla. Cada **fila** es una aplicación: las tres integraciones, más una fila por cada tipo genérico que anuncie algún Worker. Cada **columna** es un equipo conectado.

```
 Aplicaciones detectadas                       [Equipo ▾] [Estado ▾]
                     ASUS              X280              T410
 Blender (integr.)   4.5.1 ✓ 23-12     4.5.1 ✓ 23-12     4.2.0 · sin comprobar
                     disponible        en pausa          disponible
 Compilación C/C++   x86_64, 16 a la vez   x86_64, 4 a la vez   no ofrecido
 zst (genérico)      ✓ 24-12           ✓ 24-12           —
 ⓘ Versiones distintas de Blender: un trabajo que pida una versión concreta solo irá a los equipos que la tengan.
```

(Boceto con datos inventados, solo para ver la forma.)

### Qué significa cada nivel en una casilla

| Nivel | Cuándo se cumple | De dónde sale |
|---|---|---|
| **Anunciado** | El Worker conectado incluye el tipo en su lista. Para la compilación: `CompileSupport.available` | `NodeFeatures.jobs.types` y `NodeFeatures.compile`, en memoria en el Master **[Hecho: `build.rs`, ya los usa `admin.rs`]** |
| **Integración** | El tipo es uno de los que usa una integración: `blender-render` (`blender::RENDER_TYPE`) o `mpi` (la plantilla de `service.rs`). Si no, es genérico | Nombre del tipo **[Hecho]** |
| **Comprobado** | En ese equipo terminó bien un trabajo de ese tipo **con la misma versión** que anuncia ahora y, **si anuncia huella del programa, también con la misma**. Se muestra la fecha del último | Tabla `jobs`: `node_id`, `job_type`, `state`, `finished_ms`, `job_type_version`, `program_sha256` **[Hecho: columnas existentes]**. Para la compilación **no se muestra** (ver la sección 9) |
| **Disponible ahora** | El equipo está conectado, no está en pausa ni vaciándose y anuncia el tipo | `nodes.state`, `paused`, `drained` **[Hecho: los da ya `admin.rs`]** |

**Versión.** Se muestra la que anuncia el Worker (`JobTypeInfo.version`). Si dos equipos tienen versiones distintas aparece una nota informativa, **nunca** un error ni un color de fallo. El texto explica que depende de lo que pida cada trabajo.

**Huella.** El Worker solo anuncia la huella de los tipos `cacheable`; en los demás, como Blender y MPI, va vacía **[Hecho: `JobRegistry::announced`]**, aunque cada trabajo sí guarda la suya. Exigir que coincidan dejaría a Blender siempre en «sin comprobar». Por eso una huella anunciada vacía no se compara, y la casilla dice «misma versión», sin afirmar que el programa sea idéntico. Si el tipo tampoco declara versión, la casilla dice «terminó bien el … (versión sin declarar)» en vez de «comprobado».

**Filtros:** equipo, nivel e integración o genérico.

**Equipos desconectados:** salen como una columna gris, «desconectado: sin datos». El Master solo guarda en memoria lo que anuncian los conectados.

## 6. Datos y cambios previstos (cuando se implemente)

- **Ampliable (decisión 5):** las integraciones son una lista de descripciones, no código aparte para cada una.
  - **En el Master:** cada entrada dice cómo se reconoce en lo que anuncia un Worker. Por ejemplo: «tipo llamado `blender-render`», «tipo llamado `mpi`» o «compilación disponible» (después de 7b, por la ficha que usa el tipo).
  - **En el panel:** cada entrada lleva sus textos en los dos idiomas.
  - El punto de lectura devuelve una fila por integración de esa lista, más una por cada tipo genérico. Las vistas dibujan filas y fichas sin saber cuántas hay.
  - Añadir una integración es añadir una entrada a cada lista y su ficha de texto.
- **Un punto de lectura nuevo**, `GET /api/v1/apps`, en el panel del Master. Junta lo que ya existe: `hub.features(node)` de cada equipo conectado, el estado de `nodes` y una consulta a `jobs` para el último trabajo terminado por tipo y equipo. Solo lee, no escribe nada.
- **Panel:** la entrada del menú, las dos vistas y los textos en dos idiomas, en `index.html`, `app.js` y `app.css`.
- **Sin cambios** en el protocolo, la base de datos (salvo, quizá, un índice si la consulta a `jobs` resulta lenta; se mide antes), los Workers y `job-types.json`.
- **Pruebas:**
  - automáticas del punto de lectura: cuatro niveles, versión distinta, huella anunciada distinta y vacía, tipo sin versión, equipo desconectado y tipo genérico;
  - en hardware real con los tres equipos: un tipo anunciado sin usar, uno comprobado, una versión distinta de Blender, un equipo en pausa y otro apagado.

## 7. Relación con la Fase 7 y el orden

- **7.0 (aislamiento) va primero** y no comparte nada con esto: 7.0 toca el Worker y esta sección solo el panel del Master. No adelanta nada de 7.0.
- **7b (huella y elección en el Master) sí cambia los datos de los que vive esta sección.** Con las fichas, el Master sabrá de verdad qué ficha usa cada tipo, en vez de deducir la integración por el nombre (`blender-render`, `mpi`).
- **Mi recomendación:** implementarla **después de 7b**. Si se hace antes, la parte que reconoce integraciones habría que rehacerla. Si se quiere antes, se puede hacer justo después de 7.0 con la deducción por nombre, sabiendo que luego cambia.

## 8. Limitaciones

1. **Integración deducida por el nombre del tipo**, hasta la Fase 7. Un dueño podría llamar `blender-render` a un tipo que no usa el adaptador. El panel lo mostraría como integración, aunque `fusion render` fallaría en ese equipo, igual que hoy. «Comprobado» lo desmentiría, porque nunca terminaría bien.
2. **Solo equipos conectados.** Lo que anuncia un equipo apagado no se conoce hasta que vuelve.
3. **«Comprobado» mira hacia atrás.** Que un trabajo saliera bien no garantiza que el siguiente, con otra escena u otros archivos, también funcione.
4. **«Disponible ahora» no reserva nada.** El equipo puede pausarse un segundo después.
5. **La Biblioteca es texto fijo.** Hay que mantenerla al día con el ROADMAP cuando cambie el estado de validación de una integración.
6. **La compilación no tiene versión de programa en el Worker.** El compilador lo pone el Master, así que la casilla muestra la arquitectura y cuántas unidades compila a la vez, no una versión.

## 9. Abierto

Todo contestado el 24-12-2026:

- **Cuándo:** después de 7b.
- **«Comprobado» de la compilación: no hay evidencia suficiente** (código leído el 24-12-2026, `crates/fusion-master/src/build.rs`):
  - Las unidades **no se guardan** en la base de datos (comentario al principio de `build.rs`).
  - El Master solo lleva unos contadores por equipo, `UnitCounts`: compiladas, errores del código, fallos y tiempo. Están **en memoria y desde que arrancó**: se pierden al reiniciar.
  - Esos contadores **no tienen ni la versión ni la huella del compilador**. El compilador va en cada unidad (`toolchain_id`), pero no se apunta por equipo.
  - **Decisión:** la casilla de la compilación no muestra «comprobado». Como mucho puede mostrar, aparte y con ese nombre, «unidades compiladas desde que arrancó el Master», que no es una validación. Si se quiere de verdad, es otro diseño (guardar evidencia), fuera de esta primera versión.
