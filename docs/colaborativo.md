# Computación colaborativa con aplicaciones externas

*English: [en/collaborative.md](en/collaborative.md)*

Cómo reparte Fusion el trabajo de programas que no son suyos: Blender (lotes), Ray (servicios) y MPI (grupos). Cómo se usa: [tipos de trabajo](tipos-de-trabajo.md) y [servicios](servicios.md).

## 1. Qué es

Fusion no reescribe esos programas. Los arranca, les da los archivos que necesitan, los conecta entre sí de forma segura, recoge lo que producen y usa para todo ello lo que ya tiene: identidad, mTLS, planificador, límites y pausa. Blender es solo el primer adaptador: archivos, lotes, servicios y grupos sirven para cualquier programa.

**Lo que no es:**
- **No acelera un programa cualquiera.** Un juego, el navegador o Word no se pueden repartir sin cambiarlos. Fusion solo reparte lo que el programa ya sabe hacer por trozos: fotogramas, tareas de Ray o procesos de MPI.
- **No es un runtime universal** (otro Ray, Legion o HPX). Si un programa necesita uno, Fusion lo arranca; no lo sustituye.
- **No toca programas ajenos sin que su dueño lo pida.** Si el dueño lo marca, Fusion puede darle prioridad a uno y observarlo desde fuera ([dashboard.md](dashboard.md), sección 4.10). Nunca lo modifica ni lo pasa a otro equipo.

| Tipo de programa | Ejemplos | Con Fusion |
|---|---|---|
| Se ejecuta muchas veces con datos distintos | `ffmpeg`, Blender, simulaciones con parámetros | Trabajos y lotes |
| Sus procesos se encuentran por una dirección que se les da | Dask, Redis, un servidor y sus clientes | Un servicio con su plantilla, sin código nuevo |
| Necesita un orden de arranque o su propio lanzador | Ray, MPI | Servicio o grupo, con adaptador (`fusion ray run`, `fusion mpi run`) |
| Necesita difusión en la red, GPU entre equipos o RDMA | Descubrimiento por broadcast, InfiniBand | No |
| Un solo proceso que no sabe repartirse | Un juego, Word | No, con ningún sistema |

## 2. Tres capas

### 2.1 Archivos (artefactos)

Un **artefacto** es un archivo que entra en un trabajo o sale de él. Todas las integraciones usan la misma capa.

- **Almacén por contenido en el Master:** cada archivo se guarda una vez, con nombre igual a su SHA-256.
- **Manifiesto:** cada trabajo lleva la lista de sus archivos (ruta relativa, SHA-256, tamaño y permisos). Los archivos van por llamadas aparte, nunca dentro de los mensajes de trabajo.
- **Caché del Worker:** el Worker pide solo lo que no tiene. Un archivo ya recibido no vuelve a viajar.
- **Trozos de 1 MiB:** tras un corte, la descarga sigue desde donde quedó. El archivo entero se comprueba al terminar.
- **Carpeta aislada:** entradas en `in/` en solo lectura, resultados en `out/`; la carpeta se borra al terminar.
- **Rutas seguras:** solo rutas relativas, sin `..`, sin rutas absolutas y sin enlaces que salgan de la carpeta. Se comprueba en el Master y en el Worker.
- **Resultados:** el Worker sube cada archivo de `out/` en cuanto deja de cambiar, sin esperar al final; al terminar solo sube lo que falta o cambió. El Master comprueba su SHA-256 y solo cuenta si el trabajo terminó bien.
- **Límites por defecto:** 2 GiB por archivo, 4 GiB por trabajo, caché del Worker de lo menor entre 5 GiB y el 10 % del disco libre (`--files-cache`), y siempre una reserva de disco para el dueño (5 %, al menos 1 GiB).
- **Limpieza:** el Master borra cada hora los archivos de trabajos terminados hace más de 7 días y los restos de subidas cortadas.

El SHA-256 asegura que el archivo llegó igual; no dice si es seguro abrirlo. Eso lo cubre la caja (bubblewrap).

### 2.2 Ciclos de vida

| Forma | Qué es |
|---|---|
| **Trabajo** | Empieza y termina en un Worker |
| **Lote** | Un trabajo grande partido en trabajos normales (`--range --per`). Cada trozo tiene sus reintentos; el lote no acepta un resultado repetido |
| **Servicio** | Procesos que siguen encendidos en varios Workers, con una red privada para ellos |
| **Grupo** | Un servicio cuyos miembros arrancan todos a la vez o ninguno |

### 2.3 Adaptadores

Lo específico de cada programa, y nada más:

- **Blender:** `"adapter": "blender"` y `fusion render`.
- **Ray:** `fusion ray run`, que arma la plantilla de un servicio.
- **MPI:** `"adapter": "mpi"` y `fusion mpi run`, que arma un grupo con un lanzador que sustituye a ssh.

## 3. Blender

```bash
fusion render escena.blend --frames 1-250
```

El Master parte el lote y cada Worker libre coge el siguiente trozo, así que uno rápido hace más trozos que uno lento. Sin `--per`, se hacen dos trozos por Worker que ayuda (uno solo si solo ayuda uno). Un Worker tan lento que su trozo no acabaría a tiempo (según su última prueba de rendimiento) no recibe ninguno, y `fusion render` lo dice; con `--per` sí recibe. Al terminar, los fotogramas bajan a una carpeta del equipo que lanzó el render. Si ese equipo se apaga, el lote sigue.

### 3.1 Dependencias

Solo se acepta un `.blend` con los recursos empaquetados (*File → External Data → Pack Resources*). Antes de empezar, el Blender del equipo que lanza revisa la escena: recursos sin empaquetar, bibliotecas enlazadas, cachés, simulaciones sin hornear, scripts y drivers de Python y motor que no sea Cycles. Si encuentra algo, **el render no empieza** y dice qué es (una textura que falta no da error en Blender: sale rosa).

### 3.2 Seguridad

Un `.blend` puede llevar scripts de Python. Por eso:

- Blender corre siempre con `--disable-autoexec` y `--factory-startup`, solo CPU. No se puede quitar.
- Las escenas que necesitan scripts no se aceptan.
- Corre en bubblewrap **sin red**, sin ver las carpetas personales, `/run`, `/var` ni los datos del Worker, con la entrada en solo lectura.
- Con los límites de CPU, memoria y procesos del Worker, como usuario sin privilegios.
- El dueño decide si su equipo renderiza: el tipo solo existe si él marca «Ayudar con Blender» en el panel de su Worker o lo añade a su `job-types.json`.

### 3.3 Compatibilidad

Cada Worker anuncia su versión de Blender y el lote exige la misma a todos sus trozos. Un Worker que no cumple no recibe trozos, y `fusion job show` dice por qué.

**Qué se compara:** los archivos transferidos, por SHA-256 exacto. Los fotogramas no tienen que ser idénticos byte a byte entre procesadores distintos: hay pequeñas diferencias numéricas. Tolerancia fijada: **PSNR ≥ 60 dB**.

### 3.4 Resultados medidos

Escena de prueba `orbita.blend` (Cycles en CPU, 64 muestras, 640×360, 24 fotogramas), Blender 4.5 LTS.

- **Calidad:** los fotogramas que hizo el ASUS por Fusion son idénticos píxel a píxel al render local. Entre el ASUS y el T410, PSNR 83-86 dB (máx. 7 de 255); entre el ASUS y el X280, 97-98 dB.
- **Un solo equipo:** `fusion render` tarda un 2-3 % más que Blender solo (43,2 s frente a 42,3 s; el 18-12-2026, unos 1,3 s más sobre 45,6 s). Ese segundo y pico es comprobar la escena, arrancar Blender en la caja y bajar los fotogramas.
- **Equipos muy distintos** (ASUS y X280, 7-8 veces más lento): el X280 no recibe trozos y el render tarda un 5 % más que Blender solo (44,4 s frente a 42,3 s), en vez del 9,6 % de cuando se le daban. El máximo teórico con los dos sería un 12 % mejor.
- **Dos equipos parecidos** (T410 con 4 CPUs y X280 con 3): **1,71 veces más rápido** que el X280 solo (354 s frente a 606 s; el T410 solo, 725 s), el 93 % de lo máximo posible. Antes de contar el trozo que ya hace el Worker rápido, el T410 se quedaba parado y tardaba 460 s.
- **Presupuesto del Worker:** con 1,2 CPUs, el T410 tardaba 2147 s en vez de 725 s, y juntos solo ganaban un 14 %. Si un equipo ayuda poco, mira su presupuesto (`fusion worker budget`).
- **Un Worker que muere a mitad:** su trozo se repite en otro, sin esperar los 150 s, y el lote acaba con los 24 fotogramas, ninguno repetido.

## 4. Servicios y red privada

### 4.1 La red privada

Cada servicio tiene **su propia red privada**, como una red local virtual solo para él:

- Cada miembro corre en su propio espacio de red (sin root) con una IP propia (`10.77.0.x`) y un nombre (`head-0`, `worker-1`) que resuelve dentro de la red.
- Dentro, cada miembro tiene todos los puertos para él: Ray y MPI abren los que quieren y se dan sus IPs unos a otros.
- TCP y UDP. Sin difusión (broadcast) ni multidifusión.
- El Worker lleva los paquetes al Master por su conexión mTLS, y el Master solo los deja pasar entre miembros del mismo servicio y con su IP de origen.

**Aislamiento:** un miembro solo llega a los miembros de su servicio. No ve la red de casa, ni el Master, ni otros servicios, ni internet. Además corre en la caja de bubblewrap y con el presupuesto del dueño. El dueño decide qué tipos permite (`"sandbox": true` en `job-types.json`).

**Por qué no un reenvío de puertos:** Ray y MPI abren puertos sobre la marcha y anuncian su propia IP, y un túnel de puertos fijos no aísla. **Por qué no una VPN:** necesita root en cada equipo y une equipos, no servicios.

**Requisito:** espacios de nombres de usuario sin root y `/dev/net/tun`. `fusion doctor` dice si el equipo puede («redes privadas para servicios»); el Master solo pone miembros en Workers que pueden.

**Velocidad medida:** entre dos Workers del mismo equipo, 142 MiB/s y 0,28 ms de ida y vuelta; entre el ASUS y el X280 por Wi-Fi, 6-10 MiB/s y 5-10 ms (el Wi-Fi sin Fusion da unos 12 MiB/s). Todo el tráfico va cifrado: con una captura de red, un texto enviado entre miembros no aparece.

### 4.2 Plantillas

Un servicio se describe con una plantilla: sus roles, cuántos miembros tiene cada uno, en qué orden arrancan (`after`, `ready`), cuántas veces se reinician (`restart`), cuáles son críticos (`critical`) y, opcionalmente, un `main`, el programa del usuario. Formato completo y variables de entorno: [servicios.md](servicios.md).

### 4.3 Ciclo de vida

| Momento | Qué hace Fusion |
|---|---|
| **Crear** | El Master elige Workers para cada rol con el planificador de siempre y crea la red privada |
| **Arrancar** | Por orden de `after`; cada rol espera a que los anteriores lleven 3 s en marcha y, con `ready`, a que su puerto conteste |
| **Reiniciar** | Un miembro que falla vuelve a arrancar con su mismo nombre e IP, si le quedan reinicios. Si un miembro crítico termina del todo, se para todo |
| **Pausa o drenado** | El miembro se para (a los 5 s) y vuelve a la cola para otro Worker, sin gastar reinicios |
| **Miembro desaparecido** | Tras 10 s sin noticias de su Worker, el Master corta las conexiones hacia él (TCP reset o ICMP), para que los demás no esperen |
| **Parar** | `main` termina, `fusion service stop`, Ctrl+C o un fallo sin arreglo. No queda ningún proceso ni ninguna red |

### 4.4 Ray

`fusion ray run script.py --workers N` arma la plantilla: `main` arranca la cabeza de Ray y ejecuta el script, cuyo `ray.init()` se une solo; los demás nodos esperan al puerto 6379 de la cabeza. Cada nodo ocupa un Worker entero (`--workers N` necesita N+1 Workers). El token de Ray se apaga: la red privada ya solo deja entrar a los miembros. Ray comprueba sus conexiones cada 10 s, así que un nodo caído se da por muerto enseguida.

**Medido en los tres equipos** (Ray 2.61): un script sin cambios reparte sus tareas entre el ASUS, el X280 y el T410 con el resultado correcto. Con el Wi-Fi del X280 apagado un minuto a mitad de 3000 tareas, Ray sigue en el ASUS, el nodo vuelve al volver el Wi-Fi y el script termina bien. Al terminar no queda nada de Ray encendido.

## 5. Grupos y MPI

### 5.1 Grupos

Un programa MPI necesita todos sus procesos a la vez desde el principio y no sobrevive a perder uno. Con `"group": true` en la plantilla:

- **Todos o ninguno:** el Master hace un reparto de prueba de todos los miembros y solo lo aplica si caben todos. Si no, no arranca ninguno y dice por qué.
- **Fallos:** todos los miembros son críticos. Si uno falla, se para el grupo entero y, con `"restart": N`, vuelve a empezar entero. Un miembro cuyo Worker se desconecta se da por perdido a los 15 s.
- **Pausa o drenado:** el grupo entero se para y vuelve a la cola sin gastar un reinicio.
- **`group_wait_secs`:** si el grupo pasa ese tiempo sin sitio, falla con el motivo.

Los grupos sirven para cualquier programa que necesite todos sus procesos a la vez.

### 5.2 Lanzar los procesos sin ssh

`mpirun` lanza los procesos remotos con un programa que se le puede cambiar (normalmente ssh). Fusion pone el suyo:

- Cada miembro que no es `main` ejecuta, dentro de su caja, un **agente** de Fusion que escucha en el puerto 7077 de la red privada.
- En `main`, `mpirun` usa como lanzador una orden de Fusion que, en vez de abrir ssh, se conecta al agente del miembro indicado y lleva su orden, su entrada, su salida y su código de salida.
- Solo los miembros del grupo llegan a ese puerto, y el agente ejecuta en la misma caja y con el mismo tipo que su miembro: no da a `main` nada que no pudiera hacer ya.
- MPI usa TCP por la interfaz `fusion0` de la red privada.

Con `"adapter": "mpi"`, el Worker arma la orden de cada miembro y anuncia su versión de Open MPI **y quién lo compiló** ("Open MPI 4.1.6 (Debian OpenMPI)"). El Master solo junta Workers con la misma: dos 4.1.6 de origen distinto (Ubuntu y conda) no se entienden.

**Medido** (ASUS y X280 por Wi-Fi, Open MPI 4.1.6 de Ubuntu/Debian): `fusion mpi run` con un proceso en cada equipo funciona (11 s en total; 5 ms de ida y vuelta y 6-9 MiB/s). Con 3 procesos y 2 equipos no arranca ninguno y dice por qué. Si se para un Worker a mitad, el grupo se para a los 15 s y dice qué miembro cayó; con `restart`, vuelve a empezar entero y termina.

## 6. Límites

- Todo el tráfico entre miembros pasa por el Master. Va bien en una red de casa; para programas MPI que se comunican mucho, haría falta la conexión directa entre Workers (pendiente).
- Sin internet desde los miembros, sin difusión y sin GPU.
- `fusion mpi run` para el grupo si cae un proceso, pero no lo relanza solo: sin puntos de control, el programa empezaría de cero.
- `fusion render`, `fusion job submit --file` y los servicios se lanzan en el equipo del Master.
- Para conectarse desde fuera a un servicio (el panel de Ray, un Jupyter) haría falta publicar un puerto: no está.
