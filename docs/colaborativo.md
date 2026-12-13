# Alfa 1: computación colaborativa con aplicaciones externas

*English: [en/collaborative.md](en/collaborative.md)*

**Estado (11-12-2026): 1a terminada.** Los pasos 1 a 4 de la sección 8 están hechos, con pruebas automáticas que cubren los casos de 5.1, y la 5.2 pasó en el ASUS y el T410 con Blender de verdad (resultados en la sección 5.2: entre equipos muy distintos ya no es más lento que el más rápido solo, y entre dos parecidos, el T410 y el X280, fue 1,68 veces más rápido). Empieza cuando se cierre la 4c (ver [ROADMAP](../ROADMAP.md#alfa-1-computación-colaborativa)). La parte 1a se puede adelantar en el laboratorio de Docker, pero ninguna parte se da por hecha sin probarla en los equipos.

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
- **Ray (1b):** un servicio «cabeza» y servicios «trabajador» que se unen a ella.
- **MPI (1c):** un grupo con la lista de compañeros de cada proceso.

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

## 6. Partes 1b y 1c, a grandes rasgos

Se diseñan en detalle cuando 1a esté probada en los equipos.

- **1b: servicios, red entre Workers y Ray.**
  - Un servicio tiene otro ciclo de vida que un trabajo: no tiene tiempo máximo, se para con la pausa o al drenar, y el Master sabe que está vivo por el latido.
  - Ray necesita que los Workers se hablen directamente. Ese tráfico nunca va abierto a la red: o por la VPN de B1 o protegido con los certificados de Fusion.
  - Ray no exige reservar todos los equipos a la vez: los trabajadores se unen y salen.
- **1c: grupos y MPI.**
  - Reserva de N equipos a la vez; si no están todos, no arranca ninguno.
  - El Master da a cada proceso la lista de sus compañeros.
  - Usa la red de 1b.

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
