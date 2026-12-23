# Tamaño de trozo automático en los lotes: `--per auto` (diseño)

**Estado:** hecho y probado en el ASUS y el T410 (laboratorio), 23-12-2026. Diseño propio, escrito durante el trabajo autónomo que pidió el usuario («si necesitas un diseño hazlo tú, razonado el cómo, porqué, cuánto y resultado»). Primera pieza de la granularidad adaptativa del [gestor de núcleos](../../gestor-de-nucleos.md) (FCM, sección 6). **No toca la ejecución transparente (A3)**, que sigue solo en F0.

## 1. Por qué

Un lote (`fusion job submit --range 1-1000 --per N`) se parte en trabajos normales de N números cada uno. Hoy N lo elige el usuario a ojo, y equivocarse cuesta:

- **N demasiado pequeño:** cada trabajo de Fusion añade de 36 a 137 ms de principio a fin (X9, medido en los tres equipos el 19-12-2026). Con unidades de 10 ms y `--per 1`, Fusion pasa más tiempo repartiendo que calculando.
- **N demasiado grande:** pocos trozos, un Worker lento se queda con el último y los demás esperan (la cola larga del lote), y un trozo que falla repite mucho trabajo.

El documento del gestor de núcleos ya lo dejaba escrito: «En Workers sale a cuenta desde unidades de alrededor de 1 s» y «El Master decide con el historial de cada tipo».

## 2. Objetivo, lo que no es y lo que sería un fracaso

- **Objetivo:** con `--per auto`, Fusion elige N para que cada trozo dure unos **3 s** según lo que tardaron los trozos anteriores de ese tipo, sin bajar de **4 trozos por hilo** de los Workers conectados (para repartir bien).
- **No es:** cambiar el tamaño de un lote ya en cola, ni partir o juntar trozos mientras corre (los trozos se crean al enviarlo, como hoy). No es un modelo de coste completo (transferencias, velocidad de cada Worker): eso sigue en [Propuesta].
- **Fracaso aunque funcione:** que `--per auto` haga un lote **más lento** que `--per 1`, o que cambie sus resultados. Los resultados no pueden cambiar: cada trozo sigue siendo un trabajo normal con su `{first}` y `{last}`; solo cambia dónde se corta.

## 3. Cómo

Al enviar el lote, en `batch.rs`:

1. **Historial:** los últimos 200 trozos **completados** de lotes del mismo tipo. De cada uno, milisegundos por número: (fin − inicio) / (last − first + 1). Se usa la **mediana** (un trozo raro no la mueve).
2. **Por tiempo:** N₁ = redondeo(3000 ms / mediana), al menos 1.
3. **Por reparto:** N₂ = techo(números / (4 × hilos)), al menos 1, con «hilos» = suma de las CPU lógicas de los Workers vistos en los últimos 2 minutos.
4. **N = mínimo(N₁, N₂).**
5. **Sin historial** (primer lote de ese tipo): N = 1, como hoy, y lo dice: el siguiente lote ya se ajusta. Así nunca empeora la primera vez.
6. Siempre escribe lo que eligió y por qué: «--per auto: 13 (unos 10 ms por número según 200 trozos anteriores; trozo de unos 0,13 s; al menos 4 trozos por hilo de 20)».

**Por qué 3 s:** con el peor coste medido (137 ms), un trozo de 3 s pierde un 4,6 % en repartir (por debajo del 5 % que usamos como ruido en las medidas). Con 1 s perdería hasta un 14 %.

**Por qué 4 trozos por hilo:** con 4 rondas, un trozo de más al final es como mucho un cuarto del trabajo de cada hilo, y el reparto por ritmo de los lotes (`batch_pace`, que no da trozos a un Worker demasiado lento cerca del final) sigue teniendo dónde elegir.

**Por qué la mediana del tipo y no de cada Worker:** al enviar el lote no se sabe qué Worker hará cada trozo. La mediana de los trozos anteriores ya mezcla los Workers rápidos y lentos que suelen trabajar; el error se paga solo en rendimiento, nunca en resultados.

## 4. Formas de hacerlo

| Opción | Ventaja | Inconveniente |
| --- | --- | --- |
| **A. Elegir N al enviar, con el historial del tipo (la elegida)** | Pequeña; los trozos siguen siendo trabajos normales (reintentos, caché, `fusion batch show` sin cambios) | Si este lote es muy distinto de los anteriores del mismo tipo, N se equivoca (solo en tiempo) |
| B. Trozos que se parten o se juntan mientras corre | Se adapta a este lote | Cambia qué es un trozo: `{first}`/`{last}` de un trabajo ya en cola, la caché de resultados, `batch show` y `batch fetch`. Mucho más código y riesgo |
| C. Un primer trozo de prueba y después el resto | Mide este lote | El lote espera a la prueba; con unidades largas la espera es larga. Se puede añadir después sobre A |

## 5. Cuánto

Unas 80 líneas de Rust en `batch.rs` y en la CLI (`--per` acepta un número o `auto`), más pruebas. Ningún cambio de protocolo ni de base de datos.

## 6. Pruebas

- **Automáticas:** sin historial da 1; con trozos de 10 ms por número da el mínimo de N₁ y N₂; con unidades largas (5 s) da 1; los trozos cubren el rango entero sin huecos ni solapes (como hoy).
- **En hardware (ASUS y T410 con cable, laboratorio):** un tipo `spinr` que gasta D ms de CPU por número (`target/rm/x9/spin -k`). Lotes de 2000 números de 10 ms con `--per 1` y con `--per auto`, y de 40 números de 3 s con los dos, alternados y repetidos. Se mide el tiempo de reloj del lote (de la creación al último fin) y la CPU total. **GO:** con 10 ms, `auto` al menos 2× más rápido que `--per 1`; con 3 s, `auto` elige 1 y tarda lo mismo (±5 %).

## 7. Resultado medido (23-12-2026, ASUS y T410 por cable, laboratorio)

Hecho como se describe (opción A): `choose_per` y `auto_per` en `batch.rs`, `--per N|auto` en la CLI. Prueba automática `per_auto_aims_at_pieces_of_seconds_but_keeps_them_spread`; todo el workspace en verde. En el equipo: Master y Worker de laboratorio en el ASUS y Worker de laboratorio en el T410 (`target/rm`, no los reales), tipo `spinr` (`spin -k K D`: K números de D ms de **tiempo de CPU** cada uno, así que tarda lo mismo en los dos equipos), `--cpus 1`. Guion `target/rm/perauto/run.py`, salida `target/rm/perauto/out.txt`. Tiempo de reloj del lote, de la creación del primer trozo al fin del último; «ocupado» es la suma de lo que duró cada trozo.

**Con varios trozos a la vez en cada Worker** (`--memory 256M`), orden alternado 1, auto, auto, 1, 1, auto:

| Lote | `--per` | Trozos | Reloj (3 pasadas) | Ocupado |
| --- | --- | --- | --- | --- |
| 2000 números de 10 ms | 1 | 2000 | 33,16 / 36,51 / 37,50 s | 95–106 s |
| 2000 números de 10 ms | auto → 25 | 80 | **2,36 / 2,26 / 2,54 s** | 26–28 s |
| 40 números de 3 s | 1 | 40 | 7,68 / 8,26 / 7,53 s | 130–137 s |
| 40 números de 3 s | auto → 1 | 40 | 8,54 / 7,68 / 7,65 s | 131–133 s |

**Con un trozo a la vez en cada Worker** (sin `--memory`; ver abajo):

| Lote | `--per` | Reloj |
| --- | --- | --- |
| 2000 números de 10 ms | 1 | 109,08 / 121,48 / 121,95 s |
| 2000 números de 10 ms | auto → 25 | **13,85 / 13,88 / 14,21 s** |
| 40 números de 3 s | 1 | 62,53 / 62,42 / 62,30 s |
| 40 números de 3 s | auto → 1 | 64,30 / 62,37 / 62,37 s |

- **GO cumplido:** con 10 ms, `auto` es de **14 a 16 veces** más rápido que `--per 1` con varios trozos a la vez (de 8 a 9 veces con uno), muy por encima del 2× pedido. Con 3 s elige 1 y tarda lo mismo: mediana de 7,68 s en los dos (pasadas sueltas dentro del ±11 %, el ruido de repartir 40 trozos; con un trozo a la vez, ±3 %).
- **Por qué tanto:** con `--per 1`, Fusion gasta en cada número más de lo que tarda el número: la suma de lo «ocupado» es de 95 a 106 s para 20 s de cálculo. Con 80 trozos, 26–28 s.
- **Lo que aprendimos de paso:** sin `--memory`, cada trabajo reserva toda la memoria del presupuesto del Worker, así que cada Worker hace **un trozo a la vez** aunque se pida `--cpus 1` (concurrencia máxima medida: 1 en cada equipo). Queda documentado en [tipos de trabajo](../../tipos-de-trabajo.md); cambiar ese valor por defecto es otra decisión, fuera de este diseño.
- **Límite que se ve en las medidas:** la mediana mezcla lotes distintos del mismo tipo. Tras los lotes de 10 ms, el primer lote de 3 s se anunció con «unos 41 ms por número»; eligió bien (1) solo porque la regla de 4 trozos por hilo lo limitaba. Tras tres lotes de 3 s, la mediana pasó a 3182 ms. Está anotado en el código como atajo (un trozo de prueba por lote sería la mejora).
- **No medido:** un lote tan grande que gane la regla de los 3 s en lugar de la de 4 trozos por hilo (con unidades de 1 ms harían falta más de 240 000 números); lo cubre la prueba automática.
