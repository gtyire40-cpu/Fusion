# Integridad de los lotes y rendimiento de la cola (diseño)

**Estado:** propuesta del 24-12-2026, **sin implementar**. Orden acordado el 24-12 a mediodía: 7.0 → **la integridad de este documento**, junto con el [panel «Aplicaciones»](2026-12-24-aplicaciones-panel-design.md) → S3-0 → hora programada → fichas. El rendimiento de la cola y las cadenas no tienen sitio todavía. Lo necesitan las [cadenas](2026-12-24-hora-y-cadenas-design.md), pero los dos problemas existen hoy.

**[Hecho]** = medido o leído en el código. **[Simulado]** = calculado aparte, con las mismas consultas. **La integridad va primero.**

## 1. Cómo reproducirlos

`bench/master_queue.py` arranca un Master y unos Workers temporales del Fusion que se le dé, con su propia carpeta. No usa el Master real.

```bash
FUSION=target/host/release/fusion python3 bench/master_queue.py forget   # unos 15 s
FUSION=target/host/release/fusion python3 bench/master_queue.py speed    # unos 75 s
```

`forget` sale con error mientras el problema exista, así que sirve de prueba antes y después.

## 2. Integridad: un lote incompleto pasa por completo

### Qué ocurre **[Hecho]**, ASUS, 24-12-2026

Un lote de 8 trozos hecho por dos Workers, 4 cada uno. Se revoca y se olvida uno:

```text
Done: 4/4 (4 completed)
batch fetch: exit 0, 4 of 8 results
```

**Fusion entrega la mitad del trabajo y dice que está entero.** La causa: el tamaño del lote no se guarda en ningún sitio. Se deduce de las filas que quedan, y `fusion master forget` borra las del Worker olvidado. Afecta a `batch show`, `batch fetch` y `fusion render`.

### Qué se comprueba hoy y qué no **[Hecho]**

| Momento | Comprobación |
|---|---|
| Llega un resultado al Master | SHA-256 de cada archivo |
| El trabajo termina | Que todos sus archivos estén en el almacén; si falta uno, falla |
| `batch fetch` | SHA-256 al copiar cada archivo |
| **Entre medias** | **Nada:** si un archivo se borra o se daña, el trabajo sigue como terminado |
| **Cuántos trozos tenía el lote** | **Nada** |

### Arreglo

1. **Guardar el tamaño.** Cada trozo lleva el número de trozos de su lote (columna `batch_pieces`).
2. **Un solo juez.** Una función decide si un lote está completo, y la usan `show`, `fetch`, `render` y, más adelante, las cadenas. Está completo si:
   - hay tantos trozos distintos como `batch_pieces`, seguidos y sin huecos;
   - todos están terminados;
   - todos sus archivos están en el almacén.
3. **`forget` conserva los trozos de lotes** y sus resultados. Sigue borrando los trabajos sueltos de ese equipo y la identidad sigue bloqueada. Con las cadenas, conserva también cualquier trabajo al que alguien espere.
4. **La limpieza cuenta por lote.** Hoy los archivos de un trozo caducan 7 días después de ese trozo, aunque al lote le falte otro. Pasan a caducar 7 días después del **último** trozo, y nunca mientras alguien los espere.
5. **`fusion batch retry` repite también los trozos dañados:** los terminados cuyo archivo falta o no coincide. `fusion job retry` seguirá negándose con uno terminado y sano. Al repetir se borra la lista de resultados anterior.

El punto 3 evita la pérdida de hoy. Los puntos 1 y 2 hacen que cualquier otra pérdida **se vea** en lugar de pasar por éxito.

### Archivos que pasan de A a B

Para las cadenas no basta con que los archivos existan. Antes de soltar B:

1. El juez dice que A está completo.
2. El Master **lee entero cada archivo y comprueba su SHA-256**, fuera del repartidor para no frenar la cola.
3. Si todo coincide, y A sigue igual, B recibe los archivos en una sola transacción.
4. Si falta uno o está dañado, B queda bloqueado y dice cuál. `batch retry` repite solo ese trozo.

El Worker de B comprueba otra vez cada archivo al recibirlo, como hoy. Coste **[Simulado]**: el SHA-256 va a 2,3 GiB/s en un hilo del ASUS, unos 2 s para el máximo de 4 GiB, más descomprimir (sin medir).

### Lotes anteriores al cambio

No guardaron su tamaño, y **no hay forma de saber si están enteros**. `show` y `fetch` lo avisarán, y una cadena no podrá esperar a uno. En tu Master real hay 13 lotes y 12 Workers olvidados: ningún lote tiene huecos en medio, pero si falta el final no se puede saber.

## 3. Rendimiento: un trabajo con muchos archivos frena la cola

### Qué ocurre **[Hecho]**, ASUS, 24-12-2026

30 000 trabajos terminados, 45 % con archivo (como la base del laboratorio), 3 Workers. Un trabajo con N archivos espera sitio, y se mide cuánto tarda en empezar otro pequeño:

| Archivos del que espera | Un trabajo pequeño empieza a los | CPU del Master |
|---|---|---|
| 0 | 0,04 s | 12 % |
| 240 | **6,2 s** | 100 % de un núcleo |
| 2000 | **25,6 s** (una sola medida) | 100 % de un núcleo |

Para saber qué Worker tiene ya los archivos, el repartidor pregunta por **cada archivo y cada Worker** (`completed_with`), y cada pregunta recorre los trabajos terminados de ese Worker. Lo repite en cada vuelta mientras el trabajo espere.

No hacen falta cadenas para sufrirlo: basta un `fusion job submit` con muchos `--file`.

### Arreglo

**Una pregunta por Worker, no por archivo.** Se leen los archivos de sus últimos 200 trabajos terminados, sin repetir listas iguales, y se busca en memoria. Usa un índice que ya existe y no cambia la base.

Se olvida lo más antiguo, y es razonable: la caché del Worker solo guarda los 5 GiB más recientes. Si se equivoca, el archivo se vuelve a enviar; el resultado no cambia.

| Consulta **[Simulado]**, 2000 archivos y 3 Workers | Hoy | Con el arreglo |
|---|---|---|
| 30 000 trabajos, 45 % con archivo | 10,9 s | 2 ms |
| 100 000 trabajos, 45 % con archivo | 49 s | 2 ms |
| 20 trabajos recientes por Worker, con 2000 archivos distintos cada uno | — | 113 ms |

El último caso pasa del objetivo de 50 ms. Si aparece en los equipos, se guardará la lista en memoria entre vueltas.

**Descartado:** mirar solo los 16 archivos más grandes, que es lo que proponía antes. Seguiría costando 0,09 s, y 0,4 s con 100 000 trabajos.

## 4. Base de datos

`batch_pieces` sube el esquema de la versión 7 a la 8. Fusion hace una copia antes. El arreglo de la cola no lo necesita, así que pueden ir en dos cambios separados.

## 5. Pruebas

**Automáticas**

- Olvidar un Worker con el primer trozo, uno del medio, el último, o todos: el lote nunca parece completo con trozos de menos, y `fetch` falla si falta algo.
- Borrar y dañar un archivo del almacén: el juez lo ve, y `batch retry` repite solo ese trozo.
- Un trozo con copia cuenta una vez. Un lote antiguo avisa.
- La limpieza no borra nada de un lote sin terminar.
- La elección de Worker es la misma que antes cuando los archivos son de trabajos recientes.

**En los equipos (ASUS, X280 y T410).** Las simulaciones no cierran nada.

| N.º | Prueba | Pasa si |
|---|---|---|
| Q1 | `master_queue.py forget`, antes y después, en los tres | Antes falla, después pasa |
| Q2 | Lote real de Blender entre los tres equipos; revocar y olvidar uno al acabar | Están todos los fotogramas |
| Q3 | Igual, a mitad del render | El lote no se da por completo hasta que otro equipo rehace lo que falta |
| Q4 | Dañar un fotograma en el almacén | Se detecta y se repite solo ese trozo |
| Q5 | `master_queue.py speed`, antes y después, 3 rondas, con el equipo libre | Con 2000 archivos, el trabajo pequeño empieza en menos de 0,5 s |
| Q6 | Lo mismo con una **copia** de la base del laboratorio (52 816 trabajos) y Workers en los tres equipos | Igual que Q5 |

Después se repite `bench/overhead.sh`, para ver que el coste normal no sube.

## 6. Límites

- Un Worker revocado pudo mentir **antes** de revocarlo. El SHA-256 dice que el archivo llegó entero, no que sea correcto. Si no te fías de él, hay que repetir sus trozos.
- La medida «antes» de 2000 archivos es una sola, con el equipo en uso. Q5 la repite bien.
- Un corte de luz puede perder un archivo recién recibido. Lo arregla S3-0. Hasta entonces, el juez lo detecta.
