# Procedencia del resultado en `fusion job show` y en el panel (diseño corto)

**Estado:** hecho y probado en el ASUS (laboratorio), 23-12-2026. Diseño propio, escrito durante el trabajo autónomo que pidió el usuario («si necesitas un diseño hazlo tú, razonado el cómo, porqué, cuánto y resultado»). Pieza de la [caché computacional](../../cache-computacional.md), sección 13 («Panel y `fusion job show`: procedencia del resultado», hasta hoy **[Propuesta]**).

## Por qué

Hoy, cuando la caché entrega un resultado, solo lo dice una línea del registro del trabajo («resultado reutilizado…»). Quien mira `fusion job show` o el panel ve «completado en 0,0 s» y no sabe si el programa corrió, de qué ejecución salen los archivos ni si ese resultado está confirmado. Con el comparador de PNG esto importa más: el archivo entregado es el de otra ejecución, con la fecha de aquel render. La regla de la caché es que el usuario siempre pueda saber de dónde sale lo que recibe.

## Qué se ve

Una línea más, solo en los trabajos **completados que tienen clave de resultado** (los de un tipo `cacheable`). Los demás trabajos no cambian.

| Caso | Texto (en el idioma del Master) |
| --- | --- |
| Corrió aquí, primera vez | calculado aquí y guardado; se confirma cuando otra ejecución de la misma petición dé la misma salida |
| Corrió aquí, confirmado | calculado aquí; confirmado: N ejecuciones de la misma petición dieron la misma salida (comparado con png-pixels-1) |
| Corrió aquí, en disputa | calculado aquí; ejecuciones de la misma petición dieron salidas distintas: no se reutiliza |
| Corrió aquí, resultado ya borrado | calculado aquí; su resultado guardado se borró después |
| Reutilizado | reutilizado de la caché: lo calculó el trabajo X en el Worker Y; para este trabajo no se ejecutó nada |
| Esperó a la misma petición | resultado del trabajo X, la misma petición, al que esperó |
| Corrió, pero no se guardó | calculado aquí; no se guardó para reutilizar (el Worker no ejecutó el programa que espera su clave) |

Siempre con los 16 primeros caracteres de la clave, para buscarla en la base.

- **`fusion job show`:** línea `Resultado: …` / `Result: …` después del estado.
- **Panel:** campo `origin` en `/api/v1/jobs/{id}` y una fila «De dónde sale el resultado» en la ficha del trabajo. El texto lo hace el Master en su idioma, igual que «Por qué aquí».

## Cómo

Una función `result_origin(conexión, trabajo)` en `jobs.rs` que solo lee: la fila del trabajo (`result_key`, `waits_for`, tiempos, `result_comparator`), la tabla `executions` (¿corrió este trabajo?, ¿cuántas ejecuciones hay?, ¿cuál fue la primera?) y la de `results` (estado). La usan `show_job` y el panel. Sin columnas ni tablas nuevas.

- **Reutilizado frente a «esperó»:** los dos terminan sin ejecutar (empiezan y acaban en el mismo milisegundo). «Esperó» solo si el trabajo al que esperaba está completado con la misma clave y los mismos archivos; `waits_for` no se borra nunca y puede quedar de una espera anterior que se canceló.
- **De qué ejecución salen los archivos reutilizados:** de la más antigua de esa clave con la misma salida que el resultado guardado (es la que lo creó).

## Formas de hacerlo

| Opción | Ventaja | Inconveniente |
| --- | --- | --- |
| **A. Calcularlo al leer (la elegida)** | Nada nuevo que guardar ni migrar; vale para los trabajos que ya existen | Unas consultas más al abrir un trabajo (las tablas tienen índice por clave) |
| B. Guardar una columna `origin` al terminar | Una lectura | Otra migración; los trabajos anteriores no la tienen; puede quedar desfasada si el resultado pasa a confirmado o a disputa después |
| C. Seguir solo con el registro | Nada que hacer | El problema de arriba |

## Cuánto

Unas 120 líneas de Rust y 3 de JavaScript, más las pruebas. Ningún cambio de protocolo.

## Pruebas

- Automáticas (en `jobs.rs`): cada caso de la tabla, y que un trabajo sin clave no muestra nada.
- En hardware: con el laboratorio del ASUS de la prueba del comparador, `fusion job show` de un trabajo de cada caso y su ficha en el panel.

## Resultado medido (23-12-2026, ASUS, laboratorio)

Hecho como se describe (opción A): `result_origin` en `jobs.rs`, línea `Resultado:` en `fusion job show`, campo `origin` en la API del panel y fila «De dónde sale el resultado» en la ficha. Prueba automática `a_cached_job_says_where_its_result_comes_from` (confirmado, reutilizado, en disputa, resultado borrado, sin clave); 413 pruebas del workspace en verde.

Sobre los trabajos reales de Blender de la prueba del comparador (base del laboratorio, solo lectura):

| Trabajo | Lo que dice `fusion job show` |
| --- | --- |
| `blender-bytes`, 1.ª y 2.ª ejecución | calculado aquí; ejecuciones de la misma petición dieron salidas distintas: no se reutiliza (clave d185fbdbcda45072) |
| `blender-png`, 1.ª y 2.ª ejecución | calculado aquí; confirmado: 2 ejecuciones de la misma petición dieron la misma salida (comparado con png-pixels-1) (clave dce2f2b56f09d767) |
| `blender-png`, 3.ª petición | reutilizado de la caché: lo calculó el trabajo 4c44415e-… en asus; para este trabajo no se ejecutó nada (clave dce2f2b56f09d767) |

`/api/v1/jobs/{id}` devuelve el mismo texto en `origin`. No se comprobó la ficha del panel a la vista (el navegador en modo invisible no dejó captura); el cambio en la página es una línea, igual que la del mensaje.
