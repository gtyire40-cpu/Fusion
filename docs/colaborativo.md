# Alfa 1: computación colaborativa con aplicaciones externas

*English: [en/collaborative.md](en/collaborative.md)*

**Estado (09-12-2026): diseño, pendiente de revisar.** No hay nada implementado. Empieza cuando se cierre la 4c (ver [ROADMAP](../ROADMAP.md#alfa-1-computación-colaborativa)). La parte 1a se puede adelantar en el laboratorio de Docker, pero ninguna parte se da por hecha sin probarla en los equipos.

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

Propuesta para 1a:

- **Listar las dependencias en el equipo que lanza el render**, que es de quien las tiene. Puede hacerlo su propio Blender, porque ahí el archivo es suyo y de confianza. Todas entran en el manifiesto con sus rutas relativas.
- Una dependencia con ruta absoluta, o que no se encuentra, **para el render antes de empezar** y dice cuál falta. Nunca se renderiza a medias sin avisar.
- Alternativa más simple: exigir en 1a un `.blend` con los recursos empaquetados (*File → External Data → Pack Resources*) y rechazar el resto. Decidir al revisar.
- Las cachés de simulación y las escenas con evaluación secuencial quedan fuera de la primera prueba.

### 4.3 Seguridad

Un `.blend` puede llevar scripts de Python. Renderizar el `.blend` de otro es ejecutar su código si nada lo impide. Por eso el adaptador combina:

- `--disable-autoexec` siempre. La documentación de Blender dice que es el comportamiento por defecto, pero se pone igual, y no se puede quitar.
- **No basta solo.** Blender documenta otras vías por las que se ejecutan scripts (por ejemplo, ciertos usos de Freestyle). Política de 1a: escenas que necesiten scripts, no soportadas.
- bubblewrap **sin red**, viendo solo la carpeta del trabajo, una carpeta temporal propia y los archivos de Blender en solo lectura.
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

## 7. Preguntas para la revisión

Antes de empezar 1a hay que decidir:

1. **Dependencias:** ¿listarlas con el Blender del equipo que lanza, o exigir en 1a un `.blend` empaquetado?
2. **Quién parte el lote:** ¿`fusion render` en el equipo que lanza, o el Master?
3. **Dónde quedan los resultados:** ¿en el almacén del Master y se descargan, o se mandan directamente al equipo que lanzó?
4. **Límites por defecto:** tamaño por trabajo, por archivo y de la caché de cada Worker.
5. **Tamaño de trozo** de las transferencias.
6. **Mensaje del protocolo:** ¿campos nuevos en `JobSubmit` (con su versión de protocolo) o un mensaje aparte para los artefactos? Tiene que seguir funcionando con los Workers ya emparejados.
7. **Tolerancia** para comparar imágenes entre equipos distintos.
