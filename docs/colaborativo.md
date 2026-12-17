# Alfa 1: computación colaborativa con aplicaciones externas

*English: [en/collaborative.md](en/collaborative.md)*

**Estado (15-12-2026): 1a terminada; diseño de 1b (segunda versión: infraestructura genérica) en la sección 6, para revisar; 1c sin empezar.** 1a (archivos de los trabajos, lotes, adaptador Blender y `fusion render`) pasó la 5.2 en el ASUS y el T410 con Blender de verdad (resultados en la sección 5.2: entre equipos muy distintos ya no es más lento que el más rápido solo, y entre dos parecidos, el T410 y el X280, fue 1,68 veces más rápido). Con un solo equipo, en la Fase 5e (13-12-2026) el render quedó a un +2 % de Blender solo.

## 1. Qué es

Hasta ahora Fusion reparte dos cosas: los trabajos que alguien envía con `fusion job submit` y las unidades de compilación de `fusion build`. Alfa 1 le enseña a repartir **el trabajo de aplicaciones que no son de Fusion**: primero Blender, después Ray y por último MPI.

La regla es que Fusion no reescribe esas aplicaciones. Las arranca, les da los archivos que necesitan, recoge lo que producen y usa para todo ello la infraestructura que ya tiene: identidad, mTLS, planificador, límites y pausa.

### Lo que no es

- **No acelera un programa cualquiera.** Un juego, el navegador o Word no se pueden repartir entre equipos sin cambiarlos, y la red es demasiado lenta para hacerlo por debajo. Fusion solo reparte lo que la aplicación ya sabe hacer por trozos: fotogramas, tareas de Ray o procesos de MPI.
- **No es un runtime universal**, ni otro Ray, Legion o HPX. Si una aplicación necesita uno de esos, Fusion lo arranca; no lo sustituye.
- **No migra procesos ajenos.** Fusion nunca mueve ni toca un programa que no haya arrancado él.

Origen: un debate del 09-12-2026 sobre si Fusion podía acelerar cualquier aplicación. La conclusión fue que no de forma transparente, pero sí mediante integraciones, y que la primera prueba tiene que ser un proyecto real de Blender en hardware real.

## 2. Lo que ya existe y se reutiliza

| Pieza | Dónde está hoy | Para qué sirve en Alfa 1 |
|---|---|---|
| Emparejamiento, identidad y mTLS | `fusion-network`, Fase 1 y 3.5 | Toda la comunicación, también la de archivos |
| Tipos de trabajo que permite el dueño | `fusion-worker/src/job_types.rs` | Cada adaptador es un tipo que el dueño activa en su Worker; sin él, su equipo no participa |
| Versión declarada del tipo (D2) | `job_types.rs` | Saber qué versión de Blender tiene cada Worker |
| Planificador, requisitos, prioridad, reintentos | `fusion-master/src/assign.rs`, Fase 5 | Repartir los trozos de un lote y reintentar los que fallen |
| cgroups, presupuesto, pausa, congelar | `fusion-resources`, Fase 3 y 5c | Igual que en cualquier trabajo |
| Aislamiento con bubblewrap sin red | `fusion-worker/src/compile.rs`, 4b | Ejecutar Blender sin red y viendo solo sus archivos |
| Transferencia comprimida con sha256 y caché por contenido | Unidades de compilación (4b, 4g), caché compartida | Base del almacén de artefactos |
| Latido con telemetría | `fusion-discovery`, Fase 2 | Anunciar qué puede renderizar cada Worker |

## 3. Arquitectura en tres capas

### 3.1 Capa común: artefactos

Un **artefacto** es un archivo que entra en un trabajo o sale de él. Se construye una sola vez y lo usan todas las integraciones; ningún adaptador lleva su propia forma de mover archivos.

- **Almacén por contenido en el Master.** Cada archivo se guarda una vez, con nombre igual a su sha256 y comprimido con zstd, como la caché compartida y los paquetes de compilador.
- **Manifiesto.** Cada trabajo lleva la lista de sus archivos de entrada: ruta relativa, sha256, tamaño y permisos. Para Blender incluye las dependencias del `.blend` (ver 4.2).
- **Caché del Worker.** El Worker pide solo los archivos que no tiene. Un archivo ya recibido para otro trozo del mismo lote no vuelve a viajar.
- **Transferencia por trozos.** Un archivo grande viaja en trozos con su propio sha256; tras un corte se repite solo el que faltó. El archivo entero se comprueba al terminar.
- **Carpeta aislada.** Cada trabajo recibe sus archivos en su propia carpeta, que se borra al terminar, como hoy.
- **Rutas seguras.** Solo rutas relativas, sin `..`, sin rutas absolutas y sin enlaces simbólicos que salgan de la carpeta. Se comprueba en el Master al recibir el manifiesto y otra vez en el Worker al colocar los archivos.
- **Resultados.** El tipo de trabajo declara qué archivos son su resultado (por ejemplo `out/*.png`). Al terminar, el Worker los sube al almacén y el trabajo guarda su manifiesto de salida.
- **Límites.** Tamaño máximo por trabajo, por archivo y de la caché de cada Worker. Un trabajo que los supera se rechaza antes de mover nada.
- **Limpieza.** Lo que ningún trabajo usa desde hace un tiempo se borra del almacén y de las cachés.

**Integridad no es inocuidad.** El sha256 asegura que el archivo llegó igual que salió. No dice nada de si es seguro abrirlo: eso lo cubre el aislamiento (4.3).

### 3.2 Capa de ciclos de vida

Las cuatro formas usan el mismo planificador y la misma cola:

| Forma | Qué es | Parte |
|---|---|---|
| **Trabajo** | Empieza y termina en un Worker | Ya existe |
| **Lote** | Un trabajo grande partido en trabajos normales (fotogramas 1–5, 6–10…). El Master lleva la cuenta y junta los resultados | 1a |
| **Servicio** | Proceso que sigue encendido hasta que se para. Se para con la pausa del dueño y al drenar el equipo | 1b |
| **Grupo** | N equipos reservados a la vez; arrancan todos o ninguno | 1c |

Un lote no es un planificador nuevo: cada trozo es un trabajo normal con sus reintentos. Si un Worker cae, sus trozos se reintentan en otro. El lote termina cuando están todos, y no acepta un resultado repetido de un trozo que ya llegó.

### 3.3 Capa de adaptadores

Lo específico de cada aplicación, y nada más:

- **Blender (1a):** tipo de trabajo `blender-render` y un comando que crea el lote.
- **Ray (1b, primer caso de prueba):** una plantilla con un servicio «cabeza» y servicios «trabajador» que se unen a ella.
- **MPI (1c, segundo caso):** una plantilla con todos sus procesos críticos y un lanzador que sustituye a ssh.

## 4. Parte 1a: artefactos, lotes y Blender

### 4.1 Cómo se usa

```bash
fusion render escena.blend --frames 1-100 --por 5
```

`fusion render` reúne el `.blend` y sus dependencias, los sube al almacén y crea un lote de 20 trabajos de 5 fotogramas. Al terminar, los fotogramas quedan en una carpeta del equipo que lanzó el render. Nombre y opciones a revisar.

En cada Worker, el adaptador ejecuta algo como:

```bash
blender --background --disable-autoexec escena.blend -o //out/frame_#### -F PNG -s 1 -e 5 -a
```

### 4.2 Dependencias del `.blend`

El `.blend` no siempre lleva todo dentro. Puede depender de texturas externas, bibliotecas enlazadas (otros `.blend`), fuentes, cachés de simulación y otros recursos. Enviar solo el archivo principal daría fotogramas sin texturas, o un fallo, en cada Worker.

**Decidido (10-12-2026):** en 1a solo se acepta un `.blend` con los recursos empaquetados (*File → External Data → Pack Resources*).

- Empaquetar no lo mete todo: las imágenes, fuentes y sonidos sí, pero las cachés de simulación no, y las bibliotecas enlazadas según la versión. Por eso **el Blender del equipo que lanza** (donde el archivo es suyo y de confianza) lista lo que quede fuera: imágenes sin empaquetar, bibliotecas enlazadas, cachés y otros recursos externos.
- Si queda algo fuera, **el render no empieza** y dice qué es. Nunca se renderiza a medias sin avisar (una textura que falta no da error en Blender: sale rosa).
- Las escenas con evaluación secuencial quedan fuera de la primera prueba.
- Listar y enviar las dependencias sueltas, más adelante.

### 4.3 Seguridad

Un `.blend` puede llevar scripts de Python. Renderizar el `.blend` de otro es ejecutar su código si nada lo impide. Por eso el adaptador combina:

- `--disable-autoexec` siempre. La documentación de Blender dice que es el comportamiento por defecto, pero se pone igual, y no se puede quitar.
- **No basta solo.** Blender documenta otras vías por las que se ejecutan scripts (por ejemplo, ciertos usos de Freestyle). Política de 1a: escenas que necesiten scripts, no soportadas.
- bubblewrap **sin red**, sin ver las carpetas personales del dueño: solo los archivos de entrada **en solo lectura**, una carpeta de salida aparte, una carpeta temporal propia y los archivos de Blender en solo lectura.
- Los límites de CPU, memoria y procesos del Worker (cgroups).
- Blender como usuario sin privilegios, como cualquier trabajo.
- El dueño del Worker decide si su equipo renderiza: el tipo `blender-render` solo existe si él lo activa y dice qué Blender usar.

### 4.4 Compatibilidad, antes de asignar

El adaptador comprueba antes de mandar un trozo, no después de fallar 50 fotogramas:

- **Versión de Blender.** El Worker la anuncia como versión de su tipo de trabajo (D2), y el lote exige la misma en todos sus Workers.
- **Motor de render** (Cycles, EEVEE) y **dispositivo**: en 1a, solo CPU.
- **Arquitectura y memoria mínima:** con los requisitos que ya existen.
- **Dependencias:** todas están en el manifiesto (4.2).

Un Worker que no cumple no recibe trozos, y `fusion job show` dice por qué, igual que hoy con los requisitos.

### 4.5 Qué se compara

Dos cosas distintas que no hay que mezclar:

- **Integridad de los archivos transferidos:** sha256 exacto, siempre.
- **Reproducibilidad del render:** no se exige que una imagen sea idéntica byte a byte entre procesadores distintos. Puede haber pequeñas diferencias numéricas entre CPU, más con GPU o con *denoising*. El propio proyecto Blender tiene un informe de diferencias entre dos renders de Cycles hechos en el mismo equipo.

Para la primera prueba: escena sencilla, CPU en todos los equipos, la misma versión de Blender, los mismos ajustes y la semilla fija.

## 5. Plan de pruebas de 1a

### 5.1 Laboratorio con Docker

Sirve para la lógica. No sustituye a bubblewrap, a los cgroups reales ni al rendimiento en equipos distintos.

| Caso | Qué tiene que pasar |
|---|---|
| Worker desconectado durante una transferencia | La transferencia sigue desde el trozo que faltaba al reconectar, o el trabajo va a otro Worker |
| Worker parado a mitad de un render | Sus fotogramas se reintentan en otro; el lote acaba completo |
| Archivo corrupto o con hash incorrecto | Se rechaza; nunca se renderiza con él |
| Caché reutilizada | El segundo trozo del mismo lote no vuelve a pedir el `.blend` |
| Resultado repetido | Un trozo que llega dos veces no duplica fotogramas |
| Reintentos | Ningún fotograma ya recibido se pierde al reintentar otro |
| Límites de almacenamiento | Un lote que no cabe se rechaza antes de mover nada |
| Rutas maliciosas en el manifiesto | `../`, rutas absolutas y enlaces que salen: rechazados en el Master y en el Worker |
| Dependencia que falta | El render no empieza y dice cuál falta |
| Worker sin Blender o con otra versión | No recibe trozos y se dice por qué |

Cada caso, con un test automático que falle sin la pieza que lo cubre, como en las fases anteriores.

### 5.2 En los equipos (ASUS, T410 y X280)

| Prueba | Criterio |
|---|---|
| Fotograma local frente a repartido, en el mismo equipo | Comparación de píxeles |
| ASUS frente a T410 | Comparación visual y tolerancia numérica, a fijar al revisar |
| Archivos de salida | Formato, tamaño y que se abren bien |
| Render interrumpido (cortar un Worker o su red a mitad) | Sus fotogramas acaban en otro Worker |
| Resultado final | Están todos los fotogramas, ninguno repetido |
| Tiempo | Repartido frente a un solo equipo, documentado sea bueno o malo |

**Criterio de finalización de 1a:** un proyecto real de Blender se reparte entre al menos dos equipos físicos y cumple esta tabla.

**Resultados (11-12-2026).** Blender 4.5.17 LTS en el ASUS y el T410; después, también en el X280 (por Wi-Fi). Escena de prueba hecha para esto (`orbita.blend`, 728 KB: un mono dorado con 3 esferas y la cámara girando alrededor; Cycles en CPU, 64 muestras, sin *denoising*, 640×360, fotogramas 1-24). Comparación con un script de prueba que usa el Python y el numpy del propio Blender (diferencia máxima y media en la escala 0-255, y PSNR).

| Prueba | Resultado |
|---|---|
| Local frente a repartido, en el ASUS | Los 22 fotogramas que hizo el ASUS por Fusion, idénticos píxel a píxel al render local (diferencia 0). Los bytes del PNG no son iguales (metadatos), los píxeles sí |
| ASUS frente a T410 | Máx. 5-7 de 255, media 0,0001-0,0002, PSNR 83-86 dB (fotograma 1 hecho por separado en cada equipo, y fotogramas 3-4 del T410 por Fusion). A simple vista no se distinguen. X280 frente a ASUS: máx. 2 de 255, PSNR 97-98 dB. Tolerancia que se fija: PSNR ≥ 60 dB |
| Archivos de salida | PNG 640×360 RGBA de 8 bits, 308-335 KB; Blender abre los 24 |
| Render interrumpido | `kill -9` al Worker del T410 a mitad de su trozo (su Blender murió con él). El trozo 3-4 se repitió en el ASUS ("2x"), sin fotogramas del trozo cortado; el lote acabó 12/12 y los 24 fotogramas son idénticos al render local |
| Resultado final | 24 de 24 en las cinco tandas, ninguno repetido ni perdido |
| Tiempo | Ver abajo: **repartir fue más lento** |

Tiempos de los 24 fotogramas, de pared:

| Cómo | Tiempo |
|---|---|
| Blender en el ASUS, sin Fusion | 47,1 s |
| Fusion, solo el ASUS (`--per 2`) | 56,4 s |
| Fusion, ASUS + T410 (`--per 2`) | 76,5 s (el ASUS hizo 11 trozos de 4,3 s; el T410, 1 de 74,3 s) |
| Fusion, ASUS + T410 (`--per 1`) | 80,6 s (ASUS 22, T410 2 de 37,1 s) |
| Fusion, ASUS + T410 + X280 (`--per 2`) | 78,4 s (ASUS 10, T410 1 de 74,7 s, X280 1 de 57,0 s) |
| Con el corte del T410 (`--per 2`) | 176,5 s (los 150 s de espera antes de repetir el trozo) |

Por qué: el T410 y el X280 renderizan un fotograma de esta escena unas 12 veces más lento que el ASUS (T410: 29 s frente a 2,4 s sin Fusion, 37 s dentro de Fusion; X280: 28,5 s dentro de Fusion), así que el último trozo de cada uno acaba mucho después que los del ASUS. Fusion añade, además, unos 0,4 s por fotograma, 9 s en 24 (arrancar Blender en cada trozo, subir y bajar archivos). Con equipos tan distintos, repartir solo compensa si los lentos reciben trozos que acaben a tiempo; la ejecución duplicada del último trozo (sección 7, punto 2) es lo que lo arreglaría. Con dos equipos parecidos se espera ganancia, pero eso no se ha medido.

**Después de la mejora (11-12-2026):** el Master ya no da trozos a quien los acabaría tarde y copia el trozo lento al final (ver [planificador](planificador.md), paso 4b). Mismos equipos y escena:

| Cómo | Antes | Después |
|---|---|---|
| ASUS solo con Fusion (`--per 2`) | 56,4 s | 50,5 s |
| ASUS + T410 + X280 (`--per 2`), 3 veces | 78,4 s | 51,0 / 50,5 / 50,0 s (los trozos del T410 y el X280 los acabó antes una copia en el ASUS) |
| ASUS + T410 + X280 (`--per 1`) | 80,6 s (solo ASUS + T410) | 51,5 s (el T410 y el X280 aportaron 1 fotograma cada uno) |
| `kill -9` al Worker del T410 a mitad (`--per 2`) | 176,5 s | 50,0 s (la copia no espera los 150 s) |

Hubo dos cambios más: el Master reparte el siguiente trozo en cuanto acaba uno, en vez de esperar a su siguiente vuelta de medio segundo (se perdían unos 0,5 s por trozo), y `fusion render` mira cada 0,5 s si el lote acabó, en vez de cada 2 s. Con eso, lo que añade Fusion bajó de 9 s a 3,4 s en 24 fotogramas (Blender solo, 47,1 s).

Todas las tandas, 24 de 24 fotogramas, y los del ASUS idénticos al render local. Ahora repartir ya no es más lento que el ASUS solo con Fusion, pero tampoco más rápido: con equipos 12 veces más lentos, el máximo teórico de los tres juntos es un 12 % (unos 45 s).

**Tamaño de los trozos (5e.5, 13-12-2026).** Cada trozo arranca Blender y carga la escena otra vez. En el ASUS solo (24 fotogramas, Blender solo 44,2 s): un fotograma por trozo 56 s (+26 %), 4 por trozo 48,5 s, 12 por trozo 47,0 s, un solo trozo 46,5 s (+5 %). Lo que queda con un trozo es la reserva para el dueño (el trabajo usa 15 de los 16 hilos, unos +2,3 %), repartir y recoger (0,8 s) y comprobar la escena (0,3 s). Por eso `fusion render` sin `--per` hace ahora **dos trozos por Worker conectado**: ASUS solo 49,6 s frente a 47,9 s de Blender (**+3,5 %**); con los tres equipos 51,7-52,2 s frente a 54,4-54,6 s con `--per 2` en la misma tanda (Blender solo 47,6 s). `fusion render` también mira cada 0,2 s si el lote acabó. *Actualizado en la 5e.7 (13-12-2026):* con un solo Worker se hace **un solo trozo** (nadie puede hacer copias de un trozo lento, y dos costaban un arranque de Blender más: +8,6 % frente a +6,4 %), y un Worker en el equipo del Master usa por defecto todas las CPUs (ver [planificador](planificador.md)). En el ASUS solo: Blender 42,3 s, `fusion render` 43,2 s (**+2,0 a +2,4 %**).

**Con dos equipos parecidos (11-12-2026): repartir sí acelera.** El T410 y el X280 tardan parecido (38,0 y 27,8 s por fotograma dentro de Fusion). Con el ASUS drenado y `--per 1`:

| Cómo | Tiempo |
|---|---|
| El X280 solo (el más rápido de los dos), con Fusion | 681,8 s |
| T410 + X280 | 406,5 s (X280 14 fotogramas, T410 10; sin copias) |

**1,68 veces más rápido**, el 95 % de lo máximo posible con esos dos equipos (385 s, sumando lo que rinde cada uno). Los 24 fotogramas, ninguno repetido; frente al render local del ASUS, PSNR de 81 dB o más.

## 6. Parte 1b: servicios y red privada entre Workers

*Diseño del 15-12-2026, segunda versión tras la revisión del mismo día: la 1b es una **capacidad genérica** de Fusion para cualquier programa que ya sepa trabajar entre varios equipos, en cualquier lenguaje. Ray es solo el primer caso de prueba (como Blender en la 1a) y MPI el siguiente (1c); ninguno es una dependencia de la arquitectura. Las preguntas abiertas están en 6.9 y lo hecho, en 6.10.*

### 6.1 Qué se quiere conseguir

Hasta la 1a, Fusion reparte trabajo que se parte de antemano en trozos independientes. Muchos programas ya saben repartirse ellos mismos entre varios equipos: MPI (C, Fortran), Ray y Dask (Python), Spark (Java), bases de datos repartidas, servidores de juegos… Todos necesitan dos cosas que Fusion aún no da:

- **Servicios:** procesos que siguen encendidos en varios equipos a la vez, con un ciclo de vida propio.
- **Red entre ellos:** que esos procesos se hablen directamente, sin abrir los equipos a nadie más.

Fusion no reescribe esos programas ni los sustituye: los arranca, los vigila, los conecta de forma segura, les pone límites y los para.

### 6.2 Qué programas funcionan y cómo

| Tipo de programa | Ejemplos | Con Fusion |
|---|---|---|
| Se ejecuta muchas veces con datos distintos | `ffmpeg`, simulaciones con parámetros | **Ya funciona** (trabajos y lotes, 1a) |
| Sus procesos se encuentran por una dirección que se les da al arrancar | Dask, Redis, un servidor y sus clientes, programas propios con sockets | **Directo**: solo una plantilla (6.4) con sus roles y órdenes, sin código nuevo |
| Necesita un orden de arranque o una forma propia de lanzar sus procesos | Ray (cabeza primero, luego los demás), MPI (`mpirun` lanza los procesos remotos por ssh) | **Con adaptador**: una plantilla más lo poco que haga falta (en MPI, un lanzador que sustituye a ssh) |
| Necesita difusión en la red local, GPU entre equipos o RDMA | Descubrimiento por broadcast, InfiniBand | **No** en la 1b |
| Un solo proceso que no sabe repartirse | Un juego, Word | **No se puede** con ningún sistema: se puede mandar entero a otro equipo libre, no partirlo |

### 6.3 La red privada de cada ejecución

Cada ejecución de un servicio tiene **su propia red privada**, como una pequeña red local virtual solo para ella:

- Cada proceso de la ejecución corre en su propio espacio de red (un *network namespace* de Linux, como los contenedores sin root) con **una IP propia** de esa red (por ejemplo `10.77.0.2`) y un nombre (`head-0`, `worker-1`).
- El Worker lleva los paquetes de esa red a los Workers de los otros miembros por una conexión **mTLS con los certificados de Fusion**, directa de Worker a Worker.
- Dentro de la red privada, cada proceso tiene **todos los puertos para él**. Ray y MPI abren los que quieran y se dan sus IPs unos a otros, y funciona, porque esas IPs son las de la red privada. Fusion no gestiona puertos de los programas.
- Funciona con TCP y con UDP. No hay difusión (broadcast) ni multidifusión: los miembros se encuentran por nombre o por la IP que Fusion les da.

**Aislamiento y permisos:**
- Un proceso de una ejecución **solo ve a los miembros de su ejecución**. No ve la red de casa, ni el Master, ni los otros servicios del equipo, ni los de otras ejecuciones, ni internet (salvo que se permita, 6.9).
- Un Worker solo acepta paquetes de una ejecución que vengan de Workers que el Master le dijo que son miembros, con su certificado comprobado. Un equipo que no es de Fusion, o que es de Fusion pero no de esa ejecución, no puede meter nada.
- Cada servicio corre además en la caja de la 1a (sin ver las carpetas personales ni los datos del Worker) y con el presupuesto del dueño.
- El dueño decide qué tipos de servicio permite en su equipo (`job-types.json`), como con los trabajos.

**Lo único que se abre en cada equipo** es un puerto de Fusion para las conexiones entre Workers (por ejemplo 50057). `fusion doctor` comprueba que el cortafuegos lo deja pasar.

**Por qué no un reenvío de puertos:** un túnel que reenvía puertos fijos (`localhost:6379` → otro equipo) no sirve para Ray ni MPI, que abren puertos sobre la marcha y anuncian su propia IP. Tampoco aísla. **Por qué no la VPN de B1 para esto:** WireGuard necesita root en cada equipo y une equipos, no ejecuciones; no aislaría unas ejecuciones de otras.

**Riesgo principal (se comprueba lo primero, 6.8):** la red privada necesita espacios de nombres de usuario sin root y el dispositivo `/dev/net/tun`. En Ubuntu 24.04 (el X280), AppArmor limita esos espacios a los programas que tienen permiso. Si en algún equipo no se puede, el plan B es que el dueño active una vez la VPN de B1, con root, solo en ese equipo.

### 6.4 Plantillas: describir una aplicación

Una aplicación se describe con una **plantilla**: sus roles, cuántos procesos de cada uno, en qué orden arrancan y qué pasa si uno falla. Ejemplo para Ray (simplificado):

```json
{
  "name": "ray",
  "roles": {
    "head":   { "type": "ray", "count": 1, "critical": true,
                "args": ["start", "--head", "--block", "--port=6379"],
                "ready": { "port": 6379 } },
    "worker": { "type": "ray", "count": "1-3", "after": "head",
                "args": ["start", "--address=head-0:6379", "--block"] }
  },
  "main": { "role": "head", "args": ["{script}"] }
}
```

- `type` es un tipo que el dueño de cada Worker permite en su `job-types.json`.
- `after` marca el orden: los `worker` arrancan cuando `head` está listo.
- `ready` dice cuándo un proceso está listo: un puerto que contesta, o una orden que termina bien. Sin `ready`, cuando el proceso lleva unos segundos vivo.
- `count` puede ser un rango: con menos equipos libres arranca con menos.
- `main` (opcional) es el programa del usuario. Cuando termina, la ejecución termina y se para todo; sin `main`, sigue hasta `fusion service stop`.
- Fusion da a cada proceso sus datos en variables de entorno: su nombre, su IP, la lista de miembros y su número (`FUSION_PEERS`, `FUSION_RANK`…), y los nombres resuelven dentro de la red privada.

Un **adaptador** es una plantilla más sus comprobaciones (que todos los equipos tengan la misma versión, como con Blender) y, si hace falta, un poco de código, como el lanzador de MPI.

*Lo que se programó (6.10) es más sencillo en algunas cosas: `count` es un número fijo, `ready` es solo un puerto y `main` es un miembro propio. El formato de verdad está en la guía, [servicios.md](servicios.md).*

### 6.5 Ciclo de vida de un servicio

**Estados:** en cola → arrancando → listo → en marcha → parando → parado o fallido.

| Momento | Qué hace Fusion |
|---|---|
| **Crear** | El Master elige Workers para cada rol con el planificador de siempre (requisitos, presupuesto, versión del tipo), crea la red privada y da a cada Worker la lista de miembros |
| **Arrancar** | Por orden de `after`; cada rol espera a que los anteriores estén listos (`ready`), con un tiempo máximo |
| **Vigilar** | El Worker vigila el proceso y lo dice en su latido; el Master sabe en todo momento qué miembros viven |
| **Reiniciar** | Según la plantilla: nunca, o si falla (hasta N veces, con espera creciente). Un miembro no crítico que se pierde se sustituye en otro Worker si `count` lo pide; si se pierde uno `critical`, la ejecución entera se para y se reintenta o se da por fallida |
| **Pausa del dueño** | Su proceso **se para** (aviso y 30 s, luego se mata), no se congela: los demás lo darían por muerto de todos modos. Si no es crítico, el Master lo sustituye en otro Worker o la ejecución sigue con menos |
| **Drenar el equipo** | Igual que la pausa, pero el Master lo sustituye primero si puede |
| **Corte del Master** | Como con los trabajos: hasta 120 s siguen; después, el Worker los para |
| **Parar** | `main` termina, `fusion service stop`, o un fallo sin arreglo: aviso a todos, 30 s, y se mata lo que quede. Se borran la red privada y los certificados de la ejecución |

Al final no queda ningún proceso ni ninguna red de la ejecución en ningún Worker. Se comprueba en cada test.

### 6.6 Cómo se usa

```bash
fusion service run plantilla.json --file datos.csv -- analisis.py   # con main: espera y recoge out/
fusion service start plantilla.json                                 # sin main: sigue encendido
fusion service list | show <id> | stop <id>
fusion ray run analisis.py --workers 3                              # adaptador: la plantilla de Ray ya hecha
```

Para conectarse desde fuera a una ejecución permanente (el panel de Ray, un Jupyter) habrá que **publicar** un puerto solo hacia el equipo que la lanzó; viene después de lo básico (6.9).

### 6.7 Lo que se reutiliza

Cola, planificador, presupuesto, límites y cgroups, caja de bubblewrap, archivos `in/` y `out/`, latido, drenado y pausa, certificados de Fusion y mTLS. Lo nuevo es el ciclo de vida de servicio, las plantillas, la red privada y las conexiones entre Workers.

### 6.8 Plan de pruebas

**1. Prueba de concepto, lo primero, sin código de Fusion:** en el ASUS (Pop!_OS), el T410 (Manjaro) y el X280 (Ubuntu 24.04), como usuario normal: crear un espacio de red con una interfaz `tun` dentro, darle una IP y pasar paquetes entre dos equipos por una conexión TLS hecha a mano. Si falla en alguno, se decide el plan B (6.3) antes de seguir.

   **Resultado (15-12-2026): superada.** En los tres equipos, sin root, se crea el espacio de red con `tun`, IP y enlace levantado (el X280 es Linux Mint 22.3 y no tiene la limitación de AppArmor: no hace falta el plan B). Entre el ASUS y el T410, con un prototipo en Python: un certificado de otra autoridad se rechaza; con el certificado bueno el ping pasa (0,9 ms); desde dentro no se llega a la red de casa; 50 MiB pasan en 1,7 s (unos 240 Mbit/s, frente a 0,47 s sin la red privada por el mismo camino). La lentitud es del prototipo en Python; el código en Rust se mide en el paso 5. Dos avisos: el ASUS, el T410 y el X280 tienen cortafuegos activo y no aceptan conexiones nuevas, así que la prueba fue por un túnel ssh: el puerto de 1b tendrá que abrirse y `fusion doctor` debe decirlo. Y el Python más nuevo (3.14) exige certificados completos (uso de clave, identificadores de autoridad); los de Fusion deben cumplirlo.

**2. Infraestructura genérica, con programas sencillos** (`nc`, `iperf3`, un servidor y clientes de prueba), con tests automáticos:
- Tres miembros en dos Workers se hablan por nombre y por IP, por TCP y UDP.
- Aislamiento: un miembro no llega a la red de casa, ni al Master, ni a otra ejecución, ni a internet. Un Worker que no es miembro no puede meter paquetes. Los certificados de una ejecución no sirven en otra.
- Ciclo de vida: orden de arranque con `ready`, reinicio con espera, sustitución de un miembro perdido, parada entera si cae uno crítico, pausa y drenado, corte del Master.
- Al terminar no queda ningún proceso ni ninguna red.
- Rendimiento: `iperf3` por la red privada frente a la red directa, en el mismo par de equipos.

**3. Ray, primera aplicación real** (adaptador): un programa de Ray sin cambios en los tres equipos, comparado con el ASUS solo; un nodo trabajador que se cae a mitad y el modo juego en otro, y el programa termina; con un capturador de red, el tráfico entre equipos va cifrado.

**4. MPI, segundo caso** (1c).

**Criterio de finalización de 1b:** en al menos dos equipos físicos, (a) programas sencillos se hablan por la red privada y no llegan a nada fuera de su ejecución, y (b) un programa de Ray sin cambios se ejecuta repartido con `fusion ray run`, sobrevive a la pérdida de un nodo trabajador, su tráfico va cifrado y al terminar no queda nada encendido.

### 6.9 Preguntas abiertas

1. **Conexión entre Workers:** directa de Worker a Worker (propuesta: más rápida; abre un puerto en cada equipo), ¿o pasando todo por el Master (no abre nada, pero el Master carga con todo el tráfico)? Se podría usar el Master solo cuando la directa no funcione.
2. **Internet desde un servicio:** cerrado por defecto (propuesta, como la caja de la 1a). ¿Permitirlo si el dueño lo marca en su tipo?
3. **Publicar un puerto hacia el usuario** (panel de Ray, Jupyter): ¿en la 1b o después? Propuesta: después.
4. **Instalar los programas** (Ray, MPI): los instala el dueño de cada equipo (propuesta, como Blender), y Fusion comprueba que las versiones coinciden.
5. **Paquetes por TCP:** llevar paquetes de red dentro de una conexión TCP funciona bien en una red local, pero puede ir mal si la red pierde muchos paquetes. Propuesta: empezar así y medir; si hace falta, cambiar el transporte más adelante (por ejemplo a QUIC) sin cambiar nada de lo demás.

### 6.10 Plan de trabajo de 1b

1. Prueba de concepto de la red privada en los tres equipos (6.8, punto 1). *Hecha, 15-12-2026.*
2. Conexiones entre Workers con mTLS y la lista de miembros que da el Master.
   *15-12-2026: primero por el Master (los tres equipos tienen cortafuegos y no aceptan conexiones nuevas; los Workers ya llegan al Master). Hecho el puente del Master (`PeerLink`, `crates/fusion-master/src/relay.rs`): solo pasa paquetes entre Workers de la misma ejecución, con pruebas. La parte del Worker va con el paso 3. La conexión directa, cuando `fusion doctor` compruebe el puerto.*
3. Red privada: espacio de red, IP y nombres por miembro, paquetes por las conexiones del paso 2.
   *15-12-2026: hecho, salvo los nombres. `fusion job submit --network NOMBRE` mete el trabajo en la red NOMBRE con su IP (10.77.0.x, en `FUSION_NET_ADDRESS`); su tipo debe tener `"sandbox": true`. Dentro de la caja, el propio binario de Fusion crea `fusion0` y se la pasa al Worker (`crates/fusion-worker/src/net.rs`); el Worker lleva los paquetes al Master, que solo los deja pasar entre trabajos de la misma red y con su IP de origen. Protocolo 8. Probado en el laboratorio con dos Workers (`crates/fusion-cli/tests/alfa1b_network.rs`: se hablan y no llegan a internet); falta en los equipos.*
4. Servicios: ciclo de vida, reinicios, pausa y drenado, parada limpia.
   *15-12-2026, primera parte hecha: `fusion service start plantilla.json | list | show | stop` (`crates/fusion-master/src/service.rs`). Una plantilla tiene `name` y `roles`; cada rol, `type`, `count`, `args`, `nodes` (opcional) y `timeout_secs` (por defecto 30 días). Todos los miembros arrancan a la vez en una red propia, con su nombre (`head-0`) en el `/etc/hosts` de su caja y en `FUSION_NAME`, y los de todos en `FUSION_PEERS`. Probado en el laboratorio.*
   *Orden de arranque hecho: un rol con `"after": "head"` espera en cola hasta que todos los `head` llevan 3 s en marcha (hora del Master); si `head` tiene `"ready": { "port": N }`, Fusion, dentro de la caja, no arranca el programa hasta que ese puerto contesta en la red privada (máximo 300 s). Si un `head` termina antes de estar listo, los que esperaban se cancelan con el motivo. La prueba del laboratorio comprueba que, sin la espera del puerto, falla.*
   *Reinicios y miembros críticos hechos: `"restart": N` (máx. 10) vuelve a arrancar un miembro que falla, con su mismo nombre e IP y espera de 1, 2, 4… s (son los reintentos de los trabajos); `"critical": true` para el servicio entero cuando ese miembro termina del todo, y `service show` lo dice. Probado en el laboratorio, y la prueba falla si se quita cualquiera de las dos cosas. *
   *`main` hecho: en la plantilla, `"main": { "type": …, "args": …, "after": … }` es un miembro más, `main-0`, siempre crítico. `fusion service run plantilla.json [--file X] [-- args]` arranca el servicio, enseña la salida de `main` en directo, baja sus resultados (`out/`) a una carpeta con el nombre del servicio, para todo al terminar y sale con el código de `main`; Ctrl+C para el servicio entero. Probado en el laboratorio (resultado bajado, código 0 y 7, Ctrl+C). *
   *Pausa y drenado hechos: un miembro de un servicio en un Worker en pausa o drenado se para y vuelve a la cola para otro Worker, sin gastar un reinicio (como los trabajos parados por prioridad), aunque su rol tuviera `nodes`. Con la pausa ya está congelado, así que no recibe aviso: lo mata el Worker a los 5 s (el diseño decía 30). Probado en el laboratorio: drenar mueve el miembro de `net-a` a `net-b` y pausar `net-b` lo devuelve. Con esto, el paso 4 está completo en el laboratorio; falta probarlo en los equipos.*
5. Plantillas, `fusion service`, variables de entorno y `fusion doctor` del puerto.
   *15-12-2026: hecho, salvo el puerto (llega con la conexión directa). El Worker comprueba al arrancar si puede crear redes privadas y lo anuncia (`JobSupport.networks`); el Master solo elige para un miembro los Workers que pueden, y si no hay, dice por qué. `fusion doctor` lo muestra. Guía para el usuario: `docs/servicios.md` y `docs/en/services.md`.*
6. Pruebas de la infraestructura genérica (6.8, punto 2), en laboratorio y en los equipos. *Hechas, ver el paso 7.*
7. Adaptador Ray y `fusion ray run` (6.8, punto 3).
   *15-12-2026: hecho en el laboratorio (Ray 2.61, en un venv del ASUS). El Worker declara un tipo `ray` (el Python del venv) y le enseña el venv con el campo nuevo `read_only` (carpetas en solo lectura dentro de la caja; nunca la de los datos del Worker). `fusion ray run script.py --workers N` arma la plantilla: `main` arranca la cabeza de Ray en su IP y ejecuta el script, cuyo `ray.init()` se une solo; los `worker` esperan a que el puerto 6379 de `main-0` conteste. El token de Ray se apaga: la red privada ya solo deja entrar a los miembros. Cada miembro ocupa un Worker entero (un trabajo sin límites reserva todo el Worker), por eso la cabeza es `main` y no un rol aparte: `--workers N` necesita N+1 Workers. Probado: un script normal de Ray reparte tareas en 2 Workers, da el resultado bien y baja su `out/`. Falta: la prueba en los equipos (el T410 necesita Python 3.12 con uv; el X280, permiso de su dueño) y el cifrado medido.*
   *16-12-2026, en el laboratorio: (a) **Velocidad** de la red privada a través del Master (prueba `alfa1b_speed`, compilación release, dos Workers en el ASUS): 142 MiB/s en una conexión TCP y 0,28 ms de ida y vuelta; no hace falta agrupar paquetes. (b) **Caída de un nodo**: se mata el Worker del nodo de Ray a mitad del script y el script termina bien. Hicieron falta dos cosas: `fusion ray run` pide a Ray que compruebe sus conexiones cada 10 s (por defecto, 5 min: las tareas esperaban para siempre a un nodo muerto), y el relay contesta por un miembro desaparecido (su Worker lleva 10 s sin enlace) con un TCP reset o un ICMP «inalcanzable», así Ray lo da por muerto en ~17 s en vez de 65. (c) **Nada encendido**: al terminar no queda ningún proceso de Ray.*
   *16-12-2026, **en los equipos** (ASUS + X280 por Wi-Fi; Master y Workers de prueba con el programa sin publicar, no la versión instalada): `fusion doctor` del X280 da ✔ redes privadas. Un servicio con un miembro en cada equipo se encuentra por nombre; desde dentro no se llega ni a internet, ni al router, ni al ASUS por la red de casa. Velocidad: 6,5-9,6 MiB/s y 5-10 ms de ida y vuelta, frente a ~12 MiB/s del Wi-Fi sin Fusion (ssh). Ray 2.61 (venv en cada equipo): `fusion ray run --workers 1` reparte 64 tareas entre los dos y baja el resultado. **Wi-Fi del X280 apagado ~1 min a mitad** de un script de 3000 tareas: Ray se para ~35 s, da el nodo por muerto, sigue solo en el ASUS; al volver el Wi-Fi, Fusion vuelve a arrancar el miembro (intento 2/3) y el nodo se une otra vez; el script termina con el resultado correcto y no queda ningún proceso de Ray en ningún equipo. Cifrado: con `tcpdump` (en un contenedor con la red del ASUS) se graba todo lo que va entre el ASUS y el X280 salvo ssh mientras un miembro del X280 manda 50000 veces la frase «FUSION-SECRETO-1b» al del ASUS: la frase no aparece en la grabación; todo el tráfico de Fusion son registros TLS (puerto 51052 del Master de prueba y 50052 del Master de verdad); el control, la misma frase mandada sin cifrar a otro puerto, sí aparece. Falta repetirlo con la versión publicada.* *17-12-2026, **repetido con la versión publicada 0.1.4** (binario de la release, ASUS + X280 por Wi-Fi): por nombre sí, a internet, al router y al ASUS por la red de casa no ("Network is unreachable"); Ray reparte 200 tareas entre los dos (con tareas de 0,2 s el ASUS las hace todas antes de que el X280 reciba ninguna); Wi-Fi del X280 apagado 61 s a mitad de 3000 tareas: el nodo cae y vuelve, el script termina con la suma correcta (esta vez el Worker volvió dentro de los 150 s y el miembro siguió sin relanzarse); la frase marcada no aparece en 2,1 MB grabados y el control sin cifrar sí; nada de Ray queda encendido. **1b cerrada.***
   *16-12-2026, **los tres equipos**: Ray 2.61 en la T410 con Python 3.12.3 instalado por uv (venv en `~/fusion-ray`; el tipo `ray` lleva también `~/.local/share/uv/python` en `read_only`, porque ahí vive el Python de uv). Al principio el nodo de la T410 no se unía: Ray no conseguía usar el nombre `main-0` (desde la caja, `/etc/hosts` y TCP iban bien); ahora cada nodo busca la IP de `main-0` y se la da a Ray. `fusion ray run --workers 2` reparte 96 tareas entre el ASUS, el X280 y la T410, con el resultado correcto y sin nada encendido al terminar. Otro fallo encontrado: al recompilar (o actualizar Fusion) con un Worker en marcha, los trabajos con red fallaban porque la caja montaba la ruta del programa, que ya no existe; ahora el Worker copia el programa que está corriendo a su carpeta de datos (`net-shim`). Además, `service run` avisa una vez de cada miembro que falla o que lleva 30 s esperando un Worker (por ejemplo, más miembros que Workers libres, o un nodo de Ray que no se puede unir), y cada nodo de Ray escribe al empezar su versión de Ray y de Python.*

## Parte 1c: grupos y MPI

*Diseño del 16-12-2026, para revisar antes de programar nada. Se apoya en lo que ya hace la 1b: servicios, red privada y adaptadores. Las preguntas abiertas están en 1c.6.*

### 1c.1 Qué se quiere conseguir

Los programas MPI (C, C++, Fortran, `mpi4py` en Python) son la forma clásica de repartir un cálculo entre varios equipos. Se diferencian de Ray en tres cosas:

- **Todos o ninguno:** un programa MPI se lanza con N procesos (*ranks*) y necesita los N a la vez desde el principio. Con uno de menos no arranca.
- **Si cae uno, caen todos:** MPI no sobrevive a la pérdida de un proceso. Se vuelve a empezar entero, o el programa guarda puntos de control.
- **Los procesos los lanza `mpirun`:** desde un equipo, normalmente por ssh hacia los demás.

Fusion no reescribe MPI: le da los N equipos a la vez, la red privada y una forma de lanzar los procesos sin ssh.

### 1c.2 Grupos: reservar N equipos a la vez

Una plantilla con `"group": true` es un **grupo**: el Master no envía ningún miembro hasta que puede colocarlos **todos a la vez**. Si no caben (por ejemplo, 4 miembros y 3 Workers libres), no arranca ninguno y `service run` dice cuántos faltan y por qué, en lugar de dejar unos en marcha esperando a otros.

- **Colocación:** el Master hace un reparto de prueba de todos los miembros con el planificador de siempre (requisitos, presupuesto, versión del tipo) y solo lo aplica si todos encajan. Si no, el grupo sigue en cola y se vuelve a probar cuando cambie algo.
- **Fallos:** en un grupo, todos los miembros son críticos. Si uno termina mal, se para el grupo entero. Con `"restart": N` en la plantilla, se vuelve a lanzar **el grupo entero**, como mucho N veces, con espera creciente, y no un miembro suelto.
- **Pausa y drenado:** si el dueño pausa un equipo del grupo, el grupo entero se para y vuelve a la cola sin gastar un reinicio. MPI no puede seguir con un proceso congelado.
- **Tiempo máximo en cola** (`"group_wait_secs"`, por defecto sin límite): pasado ese tiempo sin sitio, el grupo se da por fallido con el motivo.

Los grupos sirven para cualquier programa que necesite todos sus procesos a la vez, no solo para MPI.

### 1c.3 Lanzar los procesos sin ssh

`mpirun` lanza los procesos remotos con un programa que se le puede cambiar: en Open MPI, `--mca plm_rsh_agent`; en MPICH, `-launcher-exec`. Normalmente es `ssh`. Fusion pone el suyo:

- Cada miembro que no es `main` ejecuta, dentro de su caja y en la red privada, un **agente** de Fusion. Es el mismo binario que ya monta la red en la caja (`/run/fusion/fusion`), con otra orden oculta. Escucha en un puerto de la red privada y espera órdenes.
- En `main`, `mpirun` usa como agente `/run/fusion/fusion __mpi-launch`. En vez de abrir ssh, este se conecta al agente del miembro indicado (`rank-1`…), le pasa la orden y las variables, y lleva su entrada, su salida y su código de salida.
- **Seguridad:** solo los miembros del grupo llegan a ese puerto (aislamiento de la 1b), y el agente ejecuta dentro de la misma caja y con el mismo tipo de trabajo que ese miembro. No da a `main` nada que no pudiera hacer ya en la red privada.
- **Red:** MPI usa TCP por la interfaz `fusion0`. El adaptador le pasa `--mca btl_tcp_if_include fusion0 --mca oob_tcp_if_include fusion0`, o las opciones equivalentes en MPICH.

### 1c.4 Cómo se usa

El dueño de cada Worker instala Open MPI (la misma versión en todos) y añade un tipo con el adaptador:

```json
"mpi": { "program": "/usr/bin/mpirun", "adapter": "mpi", "sandbox": true, "files": true }
```

Con `"adapter": "mpi"`, el Worker arma él mismo la orden de cada miembro: el agente en los ranks y `mpirun` con el agente de Fusion en `main`, como hace el adaptador de Blender. El Worker anuncia la versión de Open MPI, y el Master solo junta Workers con la misma.

```bash
fusion mpi run ./simulacion --ranks 4 --file entrada.dat -- --pasos 1000
```

- Cada miembro ocupa un Worker entero, como en `fusion ray run`. `--ranks 4` necesita 4 Workers libres: `main` (rank 0) y 3 más.
- El programa (`./simulacion` o un script de `mpi4py`) viaja como archivo de entrada a todos los miembros. Lo demás es como `service run`: salida en directo, `out/` de `main` a una carpeta con el nombre del servicio, Ctrl+C lo para todo.

### 1c.5 Rendimiento: qué esperar

Hoy todo el tráfico entre Workers pasa por el Master: unos 10 MiB/s por Wi-Fi y unos 140 MiB/s entre Workers del mismo equipo. MPI es muy sensible a la latencia, así que solo ganarán los programas que calculan mucho y se comunican poco (barridos de parámetros, Monte Carlo, simulaciones con pocos intercambios). Para los que se comunican mucho, la **conexión directa entre Workers** (6.9, pregunta 1) se vuelve importante. Hay que medirlo con un programa MPI conocido antes de decidir si la 1c la necesita.

### 1c.6 Preguntas abiertas

1. **Versiones de MPI:** Open MPI exige la misma versión en todos los equipos. Manjaro (T410) y Mint (X280) traen versiones distintas. ¿Lo instala cada dueño por su cuenta (propuesta, como Ray y Blender, con comprobación de versión), o Fusion recomienda una forma común (conda, Spack, uv con `mpi4py` y su MPI)?
2. **Open MPI y MPICH:** ¿los dos desde el principio, o solo Open MPI? Propuesta: solo Open MPI; MPICH después si alguien lo pide.
3. **Puntos de control:** ¿Fusion ayuda a reanudar un programa que guarda su estado (le devuelve su último `out/` al relanzar el grupo)? Propuesta: después.
4. **Conexión directa entre Workers:** ¿entra en la 1c? Propuesta: medir primero (1c.5).

### 1c.7 Plan de pruebas

1. **Laboratorio:** un «hola mundo» de MPI y un `allreduce` entre dos Workers de prueba. Un grupo de 3 miembros con 2 Workers no arranca y dice por qué. Matar un rank para el grupo entero y, con `restart`, lo relanza entero. Al terminar no queda ningún proceso.
2. **En los equipos** (ASUS, X280, T410): un programa MPI conocido repartido entre los tres, con el tiempo comparado con el ASUS solo. Apagar el Wi-Fi de uno: el grupo se para y vuelve a empezar. El tráfico sigue cifrado.

**Criterio de finalización de 1c:** en al menos dos equipos físicos, un programa MPI sin cambios se ejecuta repartido con `fusion mpi run`; un grupo que no cabe no arranca a medias; la pérdida de un equipo para el grupo y lo relanza; y al terminar no queda nada encendido.

### 1c.8 Plan de trabajo

1. Grupos en el Master: colocación de todos a la vez, fallos y reinicios del grupo entero, y pausa (1c.2), con pruebas de laboratorio usando programas sencillos. *16-12-2026: hecho y probado en el laboratorio (pruebas `a_group_starts_only_whole_and_starts_again_whole`, `a_group_that_finds_no_room_in_time_fails` y `alfa1c_groups`); cómo se usa, en [servicios.md](servicios.md).*
2. El agente y `__mpi-launch` (1c.3), probados con Open MPI en el laboratorio. *16-12-2026: hecho y probado en el laboratorio con Open MPI 4.1.6 (prueba `alfa1c_mpi`: 3 procesos en 3 Workers se suman con `MPI_Allreduce`, sin ssh). Las órdenes ocultas son `__fusion-mpi-agent` (puerto 7077 de la red privada) y `__fusion-mpi-launch`. Dos cosas aprendidas: dentro de la caja el miembro es root de su espacio, y Open MPI lo rechaza si no se le avisa; además, cada proceso de Open MPI buscaba gráficas y pantallas al arrancar (unos 5,7 s cada uno en la caja). Sin esa búsqueda, la prueba pasó de 23 a 11 s.*
3. El adaptador `mpi` (orden de cada miembro y versión de Open MPI) y `fusion mpi run`. *16-12-2026: hecho y probado en el laboratorio (`alfa1c_mpi`: `fusion mpi run --ranks 3` con un script de Python en 3 Workers; y con una versión que nadie tiene, no arranca nada y dice por qué). Cómo se usa, en [servicios.md](servicios.md).*
4. Pruebas en los equipos y medidas (1c.7). Según lo que salga, la conexión directa entre Workers. *16-12-2026, ASUS + X280 por Wi-Fi, con el programa sin publicar (a1397b4df67b) y Open MPI 4.1.6 en los dos: `fusion mpi run --ranks 2` funciona (11 s en total). Se midieron 5,3 ms de ida y vuelta y 9,0 MiB/s, igual que la 1b. Si se para el Worker del X280 a mitad, MPI se queda esperando y Fusion para el grupo a los 150 s (lo que espera a que vuelva un Worker) y dice qué miembro cayó. La T410 tiene Open MPI 5.0.11: se le instaló el 4.1.6 de conda en `~/fusion-mpi`, pero no se entiende con el 4.1.6 de Ubuntu (PMIx 3 interno frente a PMIx 5 del sistema: "ORTE has lost communication with a remote daemon"). Ahora Fusion anuncia quién lo compiló ("Open MPI 4.1.6 (Debian OpenMPI)") y no los junta; cada agente usa el Open MPI de su equipo (`--noprefix`); un miembro de grupo se da por perdido a los 15 s. Con el de conda también en el ASUS (`target/rm/fusion-mpi`), el ASUS y la T410 se juntan bien (el X280 queda fuera, con el motivo) y un programa sin MPI va en 6,5 s; pero un programa MPI se cuelga en `MPI_Init` de la T410, justo tras "PMIx_client init", esperando un cerrojo. Fuera de Fusion, en la T410 sola, funciona. Con `PMIX_MCA_gds=hash` sigue igual. Con el de conda en el ASUS y el X280 se cuelga igual, así que es el Open MPI de conda dentro de Fusion, no la T410. La prueba por ssh sin Fusion no sirvió para comparar: también se colgó el de Ubuntu, seguramente por un cortafuegos en las conexiones directas. Por ahora solo vale el Open MPI de los paquetes de Ubuntu/Debian; la T410 queda fuera de MPI.* *17-12-2026, **con la versión publicada 0.1.4** (ASUS + X280 por Wi-Fi, Open MPI 4.1.6 de Ubuntu/Debian): `fusion mpi run` con un proceso en cada equipo, 11 s; 4,95 ms y 6,0 MiB/s. Con 3 procesos y 2 equipos no arranca ninguno y dicen por qué. Con el Worker del X280 parado a mitad, el grupo se para a los 15 s y dice qué miembro cayó. Un grupo con `"restart": 1` vuelve a empezar entero en los dos equipos al volver el Worker ("its whole group starts again in 1 s") y termina. No queda ningún proceso de MPI. `fusion mpi run` para el grupo pero no lo relanza: sin puntos de control, el programa empezaría de cero. **1c cerrada.***

## 7. Decisiones de la revisión (10-12-2026)

1. **Dependencias:** `.blend` empaquetado, comprobado antes de empezar con el Blender del equipo que lanza (4.2).
2. **Quién parte el lote:** el Master. `fusion render` solo dice qué fotogramas y de cuántos en cuántos. Si el equipo que lanzó se apaga, el lote sigue. El reparto es dinámico sin código nuevo: el lote son muchos trozos pequeños y cada Worker que queda libre recibe el siguiente, así que uno rápido hace más trozos que uno lento. Desde el 11-12-2026, un Worker lento no recibe trozos que acabaría tarde, y el último trozo lento se copia en otro Worker (planificador, paso 4b).
3. **Dónde quedan los resultados:** en el almacén del Master; el equipo que lanzó los descarga (`fusion render` espera y los baja; si se cortó, se bajan después). El Worker los sube a un sitio temporal, el Master comprueba su sha256 y solo cuentan cuando el trozo terminó bien: un fotograma de un trozo que falló o se cortó nunca cuenta.
4. **Límites por defecto**, que el dueño puede cambiar: 2 GiB por archivo, 4 GiB por trabajo, caché de cada Worker de lo menor entre 5 GiB y el 10 % del disco libre (se borra lo que lleva más tiempo sin usarse), y siempre un mínimo de disco libre para el dueño.
5. **Trozos de 1 MiB**, como los paquetes de compilador. Que se adapte a la red, no: la conexión ya regula la velocidad; se revisa si las medidas lo piden.
6. **Protocolo:** los archivos van por llamadas aparte (como `GetToolchain`), nunca dentro de los mensajes de trabajo; `JobSubmit` solo lleva el manifiesto. Versión de protocolo nueva. Un Worker antiguo sigue funcionando: no anuncia `blender-render` y nunca recibe estos trabajos.
7. **Tolerancia entre equipos: medida el 11-12-2026 (sección 5.2), con el T410 en lugar del X280: PSNR 83-86 dB, máx. 7 de 255; se fija PSNR ≥ 60 dB.** Plan original: Se renderiza el mismo fotograma con la misma escena y ajustes en el ASUS (dos veces) y en el X280, y se miden la diferencia máxima, la media y el PSNR con un script de prueba (sin librerías nuevas en Fusion). La tolerancia sale de esas medidas. Hace falta instalar Blender en los dos equipos.

Fusion no depende de Blender: archivos, lotes, reintentos y resultados son de la capa común (sección 3) y Blender es el primer adaptador.

## 8. Plan de trabajo de 1a

1. **Artefactos genéricos.** *Hecho el 10-12-2026, probado en el ASUS y el T410 el 11-12-2026 con Blender (sección 5.2): test `alfa1a_files` (ida y vuelta, caché, reanudación desde media descarga, descarga corrupta, enlaces en `out/`, tipos sin archivos y rutas peligrosas).* Almacén por contenido en el Master; manifiesto en `JobSubmit` (protocolo 7); descarga reanudable por posición (`GetArtifact`) y subida de resultados (`PutArtifact`); en el Worker, entradas en `in/` en solo lectura y resultados en `out/`; `fusion job submit --file` y `fusion job fetch`. Se prueba con un tipo de trabajo cualquiera, sin Blender.
2. **Límites y limpieza.** *Hecho el 10-12-2026 (sin probar en los equipos): reserva de disco para el dueño (5 %, al menos 1 GiB) en el Master y en el Worker; caché del Worker con límite (`--files-cache`) que borra lo usado hace más tiempo; el almacén del Master borra cada hora lo que ningún trabajo necesita (archivos de trabajos terminados hace más de 7 días) y los restos de subidas cortadas.* Antes: límites por archivo y por trabajo, caché del Worker (lo usado hace más tiempo se borra primero) y limpieza del almacén.
3. **Lotes.** *Hecho el 10-12-2026, probado en el ASUS y el T410 el 11-12-2026 con Blender (sección 5.2): `job submit --range --per` con `{first}` y `{last}`, `fusion batch show` y `fusion batch fetch`; test `alfa1a_batch` con dos Workers.* Antes: un trabajo grande partido en trozos, con su recogida y sin trozos repetidos.
4. **Adaptador Blender.** *Hecho el 10-12-2026 (sin probar con Blender de verdad): `"adapter": "blender"` en `job-types.json` (el Worker arma la orden: `--disable-autoexec`, `--factory-startup`, solo CPU); bubblewrap sin red que oculta las carpetas personales, `/run`, `/var` y los datos del Worker, con la entrada en solo lectura; el Worker anuncia su versión de Blender y el lote la exige a todos (`req_type_version`); `fusion render` comprueba la escena con el Blender local (recursos sin empaquetar, bibliotecas, cachés, simulaciones sin hornear, scripts y drivers de Python, motor que no es Cycles) y espera, recoge o se cancela con `fusion batch cancel`. Test `alfa1a_render` con un Blender falso que comprueba la caja desde dentro. La caja no es solo de Blender: `"sandbox": true` la da a cualquier tipo de trabajo (test `alfa1a_files` con un script normal).* Antes: bubblewrap sin red, `--disable-autoexec`, comprobación del empaquetado y `fusion render`.
5. **Pruebas:** laboratorio (5.1) y equipos (5.2). *10-12-2026: los casos de 5.1 tienen test automático con procesos locales (no Docker): corte y reanudación de una descarga, Worker que se cae a mitad de un lote y vuelve (`alfa1a_batch`), archivo corrupto, caché reutilizada, rutas peligrosas (`alfa1a_files`), dependencia que falta y Worker con otra versión (`alfa1a_render`); límites y resultado repetido, con tests unitarios. 5.2 hecha el 11-12-2026 en el ASUS y el T410 (sección 5.2).*

Primera versión: `fusion job submit --file` y `fusion render` se lanzan en el equipo del Master, como `fusion job submit` hoy. Lanzarlos desde otro equipo (por el mismo camino que `fusion build` con permiso) viene después.
