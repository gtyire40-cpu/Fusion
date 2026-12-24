# Hora de inicio y trabajos encadenados (diseño)

**Estado:** decisiones principales aprobadas por el usuario el 24-12-2026 (sección 10), **sin implementar**. El aislamiento (7.0) va antes que todo esto.

**[Hecho]** = leído en el código o medido. **[Estimado]** = cálculo mío, sin probar.

## 1. Para qué

Dejar preparado por la tarde un trabajo que Fusion haga solo por la noche: a las 23:00 empieza un render repartido y, cuando acaba bien, se monta el vídeo.

```bash
fusion render escena.blend --at 23:00
#   Lote 3f2a91c4… en cola: empieza el 24-12-2026 a las 23:00 (CET)
fusion job submit --after 3f2a91c4 --retries 3 montar
#   Trabajo 88b0… en cola: empieza cuando termine bien el lote 3f2a91c4
```

**Dentro:** `--at` en `fusion job submit` (también con `--range`) y en `fusion render`; `--after` en `fusion job submit`; `fusion batch retry`.

**Fuera:** repeticiones («cada noche»), esperar a varios trabajos a la vez, ramas y condiciones, un archivo que describa la cadena, crear cadenas desde el panel, servicios, grupos MPI y especulativos. Tampoco puntos de guardado ni caché de Rust, que quedan como propuestas futuras.

**Sería un fracaso aunque funcione:** montar un vídeo con fotogramas de menos, repetir un render ya hecho, o frenar la cola de los demás trabajos.

## 2. Qué se reutiliza **[Hecho]**

| Pieza que ya existe | Para qué sirve aquí |
|---|---|
| `jobs.not_before_ms` | La hora de inicio. Las dos consultas que reparten trabajos ya la respetan, con `--node` y sin él (`assign_waiting`, `collect_commands_for`) |
| El repartidor, cada 0,5 s y al acabar un trabajo | Lanza B enseguida; no hace falta otro reloj |
| Lotes, reintentos y `fusion job retry` | Repetir solo lo que falló |
| Almacén de archivos por contenido | B usa los resultados de A sin copiarlos otra vez en el Master |
| `batch::piece_rows` | Saber si un lote está completo, contando bien las copias de trozos lentos |
| SQLite, ya incluido | Pasar de hora local a UTC con cambio de hora, sin dependencias nuevas |

No sirven `wait_members` (espera a que otro **arranque**, dentro de un servicio) ni `waits_for` (espera el resultado de una petición **idéntica**).

Los trabajos se encolan en el Master y se guardan en su base de datos. Un trabajo que espera nunca sale hacia un Worker, así que **no ocupa ninguno y el protocolo no cambia**.

## 3. Formas de hacerlo

| Forma | A favor | En contra |
|---|---|---|
| **A. `not_before_ms` y una columna nueva** *(recomendada)* | Poco código; el estado ya sobrevive a reinicios | Una sola dependencia por trabajo |
| B. Tabla de dependencias (grafo) | Varios padres, ramas | Ciclos, estados nuevos y otra tabla que S3 tendría que copiar. Nadie lo ha pedido |
| C. Sin tocar Fusion: temporizador de systemd con `fusion render … && fusion job submit …` | Se puede intentar hoy | Un temporizador temporal se pierde al reiniciar; los fotogramas salen del Master y vuelven a entrar; los reintentos son a mano |

Con A se puede pasar a B más adelante si algún día hacen falta varios padres.

## 4. Hora de inicio (`--at`)

**`not_before_ms` se puede reutilizar tal cual.** Hoy guarda «no reintentar antes de», que es el mismo significado. Un reintento la sobrescribe, pero para entonces la hora programada ya pasó.

| Caso | Qué hace |
|---|---|
| `--at 23:00` | La próxima vez que sean las 23:00: hoy o, si ya pasaron, mañana. Siempre imprime fecha y zona |
| `--at "2026-12-25 23:00"` | Ese momento. Si ya pasó, error |
| **Zona horaria** | La del equipo donde se escribe la orden (el Master). Se guarda el instante en UTC: cambiar luego la zona no lo mueve |
| **Hora que no existe** (28-03-2027, 02:30) | Error. SQLite la convierte en 01:30 sin avisar **[Hecho]**, así que se convierte de vuelta y se compara. También caza el 30 de febrero |
| **Hora repetida** (31-10-2027, 02:30) | La segunda, la de invierno **[Hecho]**. Se ve en la zona impresa |
| **Master apagado o suspendido a esa hora** | Empieza en cuanto vuelve. No caduca |
| **Ningún Worker libre a esa hora** | Espera, como cualquier trabajo, y dice por qué |
| **`fusion job retry` antes de la hora** (cancelado y repetido) | Empieza ya: es lo que hace hoy |

**Cambios pequeños que arrastra:**
- El panel diría «siguiente intento en 5 h». Pasa a «no antes de las 23:00», que vale para los dos casos.
- `fusion job stats` contaría las horas programadas como espera en cola. Debe contar desde `not_before_ms` si es posterior al envío.
- `fusion render --at` no espera en la terminal, como `--no-wait`.
- `fusion render` elige los equipos **al enviarlo**, y si solo ve uno útil fija el lote a él **[Hecho]**. A las 18:00 eso no dice nada de las 23:00: con `--at` no se fija ninguno.
- La escena se copia al enviarla. Lo que cambies después en el `.blend` no entra, y la orden debe decirlo.

## 5. Trabajos encadenados (`--after`)

Una columna nueva, `waits_after`, con el ID del trabajo o lote anterior. Está vacía si no espera a nadie.

**Regla única:** en cada vuelta, el repartidor mira los trabajos en cola con `waits_after`. Si el anterior terminó bien **entero** y sus archivos pasan la [comprobación](2026-12-24-integridad-y-cola-design.md#archivos-que-pasan-de-a-a-b), en una sola transacción:

1. pone en la entrada de B los resultados de A, además de sus propios `--file`;
2. anota en el registro de B de quién vienen;
3. vacía `waits_after`, y B pasa a ser un trabajo normal.

La condición se calcula de lo guardado, no de un aviso que se pueda perder. Por eso un reinicio no necesita nada especial.

| Caso | Qué pasa |
|---|---|
| **A termina bien** | B empieza en la vuelta siguiente, si hay sitio |
| **A falla o se cancela** | B **no se ejecuta**. Queda en cola y dice «bloqueado: el lote 3f2a tiene 2 trozos fallidos; repítelos con `fusion batch retry 3f2a`» |
| **Falta un archivo de A o está dañado** | B queda bloqueado y dice cuál. `fusion batch retry` repite solo ese trozo |
| **Se repite lo fallido y sale bien** | B arranca solo. Los trozos terminados no se tocan |
| **B falla** | `fusion job retry B`: los archivos ya están en su entrada, A no se repite |
| **Se cae un Worker durante A** | Reintentos de hoy (3 por trozo). A no está completo, así que B espera |
| **Se cae un Worker durante B** | Un trabajo suelto tiene **0 reintentos** por defecto **[Hecho]**: por eso el ejemplo lleva `--retries 3` |
| **El Master se reinicia** | Antes del paso 3, se repite entero; después, B ya es normal. Nunca a medias ni dos veces |
| **`--after` de algo que no existe** | Error al enviar. Como el anterior tiene que existir y no se puede cambiar, **no puede haber ciclos** |
| **A ya había terminado** | B empieza enseguida |
| **`--at` y `--after` juntos** | Se cumplen los dos: B espera a A y a la hora |

- **Una cadena de tres** es C con `--after B`.
- **B es un trabajo, no un lote,** en esta versión. Cada trozo guardaría la lista entera de archivos de A, y con miles de trozos la base crecería mucho.
- **Los resultados de A se pasan siempre.** Si A deja archivos, el tipo de B necesita `"files": true`. Un B que solo quiera el orden queda para cuando alguien lo pida.

**`fusion batch retry <lote>`** repite cada trozo que terminó mal o cuyos archivos faltan o están dañados. Los completados y sanos se saltan.

## 6. El ejemplo completo

En cada Worker con ffmpeg, en `job-types.json`:

```json
"montar": {
  "program": "/usr/bin/ffmpeg",
  "fixed_args": ["-loglevel", "error", "-framerate", "24", "-start_number", "1",
                 "-i", "in/frame_%06d.png", "-c:v", "libx264", "-pix_fmt", "yuv420p", "out/video.mp4"],
  "files": true,
  "sandbox": true
}
```

`fusion render` ya nombra los fotogramas `frame_000001.png` **[Hecho]**.

| Hora | Qué ocurre |
|---|---|
| 18:00 | Se envían las dos órdenes. No se ocupa ningún Worker |
| 23:00 | Los trozos del render salen hacia los Workers libres |
| 01:10 | El T410 se apaga. Su trozo se reintenta en otro equipo |
| 02:30 | Último trozo completo. `montar` recibe los fotogramas y empieza |
| 02:40 | Vídeo hecho. Por la mañana: `fusion job fetch 88b0 video/` |

**Con 7.0:** `montar` va en la caja como cualquier otro tipo. Si el aislamiento de un equipo no es efectivo, B no va a ese equipo. Las cadenas no abren ninguna excepción.

## 7. Riesgos y límites

| Riesgo | Qué hacer |
|---|---|
| **B con muchos archivos frena la cola.** Medido con el Fusion actual: con 2000 archivos esperando, un trabajo pequeño tarda 25,6 s en empezar, en vez de 0,04 s | **Obligatorio antes de las cadenas:** [arreglo de la cola](2026-12-24-integridad-y-cola-design.md#3-rendimiento-un-trabajo-con-muchos-archivos-frena-la-cola) |
| **Vídeo con fotogramas de menos.** Reproducido: tras `fusion master forget`, un lote con 4 de 8 resultados se entrega como completo | **Obligatorio antes de las cadenas:** [integridad de los lotes](2026-12-24-integridad-y-cola-design.md#2-integridad-un-lote-incompleto-pasa-por-completo). `forget` conserva los trozos de lotes y los trabajos a los que alguien espera |
| **Los archivos caducan a los 7 días** y B puede seguir bloqueado | La limpieza conserva los resultados de A mientras alguien los espere |
| **Límites por trabajo:** 4 GiB, 2 GiB por archivo y 10 000 archivos **[Hecho]**. 1000 PNG de 5 MB no caben | B termina en fallo con el motivo; los fotogramas siguen en el Master (`fusion batch fetch`). No se sube el límite aquí |
| **Dos trozos dejan el mismo nombre** | B falla con el motivo, como hace hoy `batch fetch`. Nunca pisa uno con otro |
| **Todo viaja al equipo de B** | Con red lenta, el montaje puede tardar más en recibir que en convertir. `--node` permite elegirlo |
| **Equipos dormidos.** Fusion no los despierta ni impide que se suspendan | Decirlo en la guía. Sin sesión abierta hace falta `loginctl enable-linger` |
| **Tiempo máximo:** 1 h por defecto | Un montaje largo necesita `--timeout` |
| **Muchos trozos programados** | Con 10 000 esperando, la consulta tarda 0,6 ms por vuelta (simulación). No es problema |
| **Corte de luz justo al terminar A** | Lo cubre S3-0 («guardado» con los archivos ya en disco). Otra razón para ir después |

**Cambio de esquema:** `waits_after` sube la base a una versión nueva. Fusion ya hace una copia antes. Volver a un Master anterior exige restaurarla y se pierde lo enviado después.

## 8. Cuándo y cuánto

| Paso | Qué | Base de datos | Tamaño **[Estimado]** | Cuándo |
|---|---|---|---|---|
| 1 | `--at` | No cambia | Unas 80 líneas | Después de S3-0 |
| 2 | [Integridad y cola](2026-12-24-integridad-y-cola-design.md), con `fusion batch retry` | Una columna | Unas 200 | La integridad, justo después de 7.0; la cola, sin sitio todavía |
| 3 | `--after` | Una columna | Unas 200 | Después de S3-0, que toca la misma tabla |

Las pruebas van aparte. **Con las fichas de la Fase 7 no se pisa:** su «juntar» une bytes o reúne carpetas y no vale para MP4; una cadena ejecuta un programa. Si S3 llega después, `waits_after` se copia con el resto de la tabla.

## 9. Pruebas

**Automáticas**
- Hora: hoy, mañana, pasada, inexistente, repetida y 30 de febrero, con zona fija. Con el SQLite que lleva Fusion: lo medido aquí es con el de Python.
- Un trabajo programado no sale antes, tampoco con `--node`, y sale tras reiniciar el Master después de la hora.
- B no arranca con un trozo en marcha, fallido o cancelado; arranca una vez al completarse, también si ganó una copia.
- Matar el Master justo antes y justo después de soltar B.
- `batch retry` no aumenta los intentos de los trozos terminados.
- `forget` y la limpieza conservan lo que B espera; un archivo borrado o dañado bloquea B; nombre repetido y más de 4 GiB dan un fallo claro.

**En los equipos (ASUS, X280 y T410)**

| N.º | Prueba | Pasa si |
|---|---|---|
| C1 | Render con `--at` a 10 minutos y los equipos libres | Empieza como mucho 1 s después, y ningún Worker trabajó antes |
| C2 | Master apagado a la hora, encendido 5 minutos después | Empieza al volver |
| C3 | Un portátil suspendido a la hora | Los demás hacen el trabajo; el portátil se suma al despertar |
| C4 | Cadena real: 240 fotogramas y montaje | El vídeo tiene 240 fotogramas (`ffprobe`) |
| C5 | Quitar el cable a un Worker durante A y durante B | La cadena acaba sola |
| C6 | Reiniciar el Master durante A, y justo al acabar A | B se ejecuta una sola vez |
| C7 | Un trozo que falla siempre; se arregla y `batch retry` | Solo se repite ese trozo y B arranca solo |
| C8 | 2000 archivos hacia B, con la base grande del laboratorio | Una vuelta del repartidor tarda menos de 50 ms |
| C9 | Caja rota en un equipo | B no se ejecuta allí |

C4 a C7 deben pasar tres veces seguidas antes de darlo por cerrado.

## 10. Decidido por el usuario (24-12-2026)

1. **Si A falla, B queda bloqueado**, no cancelado. Cuando A se recupera y termina bien, la cadena sigue.
2. **B puede ser un trabajo suelto**; no hace falta que sea un lote.
3. **La hora programada y las cadenas van después de S3-0** (la hora iba antes; cambiado el 24-12 a mediodía).
4. **Antes de las cadenas** se resuelven la [integridad de los lotes y el rendimiento de la cola](2026-12-24-integridad-y-cola-design.md). La integridad tiene prioridad.
5. **B nunca se ejecuta** si a A le faltan resultados o no están verificados. Los archivos se comprueban antes de empezar B.
6. Las simulaciones detectan problemas; **solo cierran las pruebas en el ASUS, el X280 y el T410**.
7. El ejemplo principal es un lote de Blender seguido de un trabajo suelto de conversión y montaje. Sin motor de flujos de trabajo.

**Orden** (24-12 a mediodía, sustituye al anterior): 7.0 → integridad de los lotes y panel «Aplicaciones» → S3-0 → hora programada → fichas. Las cadenas y la cola, sin sitio todavía. No se adelanta código de las cadenas.
