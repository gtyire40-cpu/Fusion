# Alta disponibilidad del Master (S3 de la hoja de ruta, diseño)

**Estado:** 24-12-2026. El usuario ha aceptado el orden de trabajo y empezar por el modo manual. La sección 5 se ha rehecho con su condición: **nunca dos Masters activos**. Todas las decisiones están tomadas (sección 12). **Nada implementado.** Va con la [Fase 7](2026-12-24-tipos-de-trabajo-ampliables-design.md).

**[Hecho]** = comprobado leyendo el código o con el modelo de la sección 9. Lo demás es propuesta. Los plazos y tiempos son de partida: **ninguno está medido**.

(«S3» en [ejecución transparente](../../ejecucion-transparente.md) es otra cosa: una regla de seguridad.)

## 1. En corto

- **Opcional.** Con un solo Master, Fusion sigue como hoy: sin mensajes, esperas ni archivos de más.
- **Se empieza por el modo manual:** un equipo de reserva con una copia al día, y una persona que decide el cambio con una orden.
- **La reserva no toma el mando sin una prueba de que el Master anterior está parado:** un código que da el propio Master al pararlo, o una persona que lo ha apagado.
- **El modo automático necesita tres equipos siempre encendidos.** Con dos no se puede hacer seguro. En tu casa, con portátiles que se apagan, **podría parar un Master sano**: queda diseñado, para más adelante.
- **Hay cuatro arreglos previos** útiles también con un solo Master. El principal: hoy el Worker borra los archivos de un trabajo cuando el Master los ha recibido y comprobado, pero el Master **no los fuerza a disco**, y el aviso final no tiene confirmación.

## 2. Objetivos

**Tiene que cumplir:**

| N.º | Regla |
| --- | --- |
| R1 | Como mucho un Master activo: ninguno acepta, envía ni da por terminado un trabajo si puede haber otro. En manual, la única forma de romperlo es que una persona diga que un equipo está apagado cuando no lo está |
| R2 | Un trabajo tiene como mucho **un resultado aceptado** |
| R3 | Un trabajo no idempotente nunca se repite solo si hay dudas |
| R4 | Lo que se ha confirmado como guardado en los dos equipos no se pierde al cambiar |
| R5 | Un equipo sin permiso no puede hacerse pasar por Master, ni siquiera siendo un Worker emparejado |
| R6 | Sin activar, nada cambia |

**No se promete:** que un trabajo se ejecute una sola vez (ningún sistema puede si un equipo desaparece); que Ray, MPI y los servicios sobrevivan a un cambio, porque su red pasa por el Master; ni protección si alguien controla el equipo del Master.

**Fracaso aunque funcione:** que una instalación pequeña tenga que entender algo de esto; que activarlo la haga menos fiable.

## 3. Cómo está hoy **[Hecho]**

| Tema | Hoy | Consecuencia para S3 |
| --- | --- | --- |
| Estado | SQLite en modo WAL. Además `artifacts/`, `toolchains/`, `shared-cache/` y la CA | Copiar solo la base no basta: faltarían los archivos de los trabajos |
| Escritura | **Las órdenes escriben directamente en la base**: `fusion job submit` no pasa por el Master en marcha | La réplica tiene que ver lo que escribe cualquier proceso, no solo el Master |
| Un Master por carpeta | `master.lock` | Solo protege dentro de un equipo |
| Copias | Diaria; y otra cifrada en un Worker, con la CA y **sin los archivos** de los trabajos | Buen punto de partida, pero de hasta un día atrás |
| Corte corto | El Worker sigue 120 s; el Master espera 150 s; al volver, el Worker dice qué trabajos tiene (`JobResume`) | La base del cambio de Master ya existe |
| Archivos de resultado | El Master comprueba cada uno por su SHA-256 y contesta; entonces el Worker lo da por entregado y borra los suyos al acabar. **El Master no hace `fsync`** de lo recibido. La base sí se fuerza a disco en cada cambio | Un corte de corriente puede dejar un trabajo «terminado» sin su archivo. Y a una reserva aún no le habría llegado |
| Aviso final | El Worker lo guarda en memoria 180 s de conexión y lo repite al reconectar. El Master no confirma que lo ha apuntado | Si se reinicia el Worker antes de repetirlo, se pierde el aviso |
| Trabajo que el Master no espera | Lo cancela en el Worker | Con una copia atrasada, cancelaría trabajo bueno |
| Identidad | El Worker acepta a quien tenga un certificado de su CA para `fusion-master` | Un certificado de reserva valdría sin cambiar los Workers, pero **no se podría revocar** |
| Clave de la CA | El Master la usa al arrancar, al emparejar y para firmar actualizaciones de Workers | Copiarla al otro equipo duplica el riesgo |
| Búsqueda | El Worker prueba primero las direcciones guardadas y luego mDNS; se queda con la primera que responde | Un Master antiguo que vuelve ganaría |
| Plazos | Usan `Instant`, que en Linux **no cuenta el tiempo suspendido** | Un portátil que despierta se creería aún al mando |

### El riesgo que no se ve

Con una copia atrasada unos segundos:

1. El Master A manda el trabajo J al X280. J pasa a «enviado».
2. A se apaga antes de copiar ese cambio. En la reserva B, J sigue **en cola**.
3. B toma el mando y manda J a otro equipo, mientras el X280 aún lo ejecuta.

Si J no es idempotente, se ha hecho dos veces. Pasa lo mismo hoy, sin S3, al recuperar una copia antigua con `fusion master restore`. Lo evita la **barrera** de la sección 6.

## 4. Formas de hacerlo

| Opción | A favor | En contra |
| --- | --- | --- |
| **A. Reserva y cambio manual** (primera) | Dos equipos; poco código nuevo; nadie toma el mando por error de la red | Alguien tiene que estar. Depende de que apague el Master anterior |
| **B. Reserva y cambio automático con testigo** (después, opcional) | Sin personas; un solo activo garantizado | Tres equipos encendidos. Sin mayoría, se para |
| C. Raft en todos los Masters | Muy probado | Obliga a rehacer cómo se escribe la base, también en las órdenes. Tres copias completas |
| D. Disco compartido, etcd u otro servicio | Poco código | Depende de algo externo: fuera del alcance de Fusion |
| E. Solo mejorar las copias | Lo más barato | Se pierde lo del último rato, y volver es trabajo a mano |

**Recomiendo A, y dejar B diseñada sobre las mismas piezas.** La época, la barrera y la lista firmada son iguales en las dos; B solo añade la votación.

**Por qué B no es para ti hoy.** Con ASUS, X280 y T410 hacen falta dos de tres encendidos. Con el T410 apagado, como ahora, apagar el X280 **pararía el ASUS aunque esté perfecto**. B tiene sentido con equipos fijos.

## 5. Quién manda

### Época

Cada toma de mando sube un número, la **época**. Se guarda en la base y viaja en el registro, en cada latido y en cada orden. Cada Worker apunta en disco la más alta que ha visto y **rechaza cualquier Master con una menor**. El Master rechazado lo sabe al momento y se para.

#### Al recuperar una copia de seguridad

La copia puede tener una época vieja: hecha en la 1, con los Workers ya en la 3, todos rechazarían al único Master que queda. Por eso:

1. El Master guarda la época también **fuera de la base**, en un archivo que `fusion master restore` no toca.
2. Con S3 activado, o si lo estuvo alguna vez, el Master recuperado queda parado. Para tomar el mando hace falta lo mismo que para promover: el código del otro, o una persona que lo ha apagado.
3. Al tomarlo, usa **una más que la mayor** que encuentre: en su archivo, en la copia, en la reserva y en los Workers que alcance. Un Worker que rechaza a un Master le dice cuál ha visto.
4. Si más tarde aparece un Worker con una mayor, el Master se para, como siempre, y se repite el paso 2. No sube la época él solo: podría haber otro al mando.
5. La lista firmada también puede ser vieja. Los Workers le devuelven la suya, y la acepta porque la firma la CA.

Los trabajos se tratan como con una reserva que no estaba al día (sección 7). Este caso no está en el modelo.

### Lista de Masters autorizados

Un documento con versión: qué equipos pueden ser Master, sus direcciones, la reserva y, en automático, los tres votantes. **Lo firma la clave de la CA.** Los Workers guardan la versión más alta y solo aceptan a un Master que esté en ella. Quitar un equipo es firmar una lista nueva.

### Modo manual

```bash
fusion master standby enable x280        # el X280 empieza a recibir la copia
fusion master standby status             # al día o no, y desde cuándo
fusion master handover x280              # cambio ordenado, con los dos encendidos
fusion master fence                      # en el ASUS: lo deja parado y da un código
fusion master promote --code K7QM-…      # en el X280, con ese código
fusion master promote --powered-off      # en el X280, si el ASUS está apagado
fusion master rejoin                     # en el ASUS, para volver como reserva
fusion master standby disable            # vuelve a un solo Master
```

#### Antes de promover: parar el anterior

Que el Master no responda **no prueba nada**: puede ser la red. Solo hay tres formas de promover, y ninguna es «no contesta».

| Situación | Qué se hace | Qué lo garantiza |
| --- | --- | --- |
| Los dos funcionan | `handover` | El activo se para él mismo antes de ceder |
| El Master falla, pero el equipo se puede usar | `fence` en él y `promote --code` en la reserva | El código solo sale cuando ya está parado |
| El equipo no arranca o no se puede usar | Apagarlo o desenchufarlo, y `promote --powered-off` | **Una persona**, y las comprobaciones de abajo |

**`fence`** funciona aunque el Master no arranque:

1. Para el servicio y toma `master.lock`, para que no quede ningún proceso.
2. Escribe en disco la marca «parado» y la fuerza a disco. Desde entonces ese Master no arranca, tampoco tras reiniciar, y **`fusion job submit` se niega en ese equipo**. Hoy esa orden escribe en la base aunque el Master esté parado **[Hecho]**: sin esto, seguiría aceptando trabajos.
3. Solo entonces enseña el código. Vale para esa época y esa reserva, una vez. Se calcula con una clave que los dos comparten desde `standby enable`.

**`promote --powered-off`**, antes de aceptar:

1. Busca al Master anterior en todas sus direcciones. Si responde, se niega y propone `handover`.
2. Pregunta a los Workers que alcanza. Si alguno sigue conectado con él, se niega: está encendido.
3. Dice hasta cuándo está al día y qué puede faltar.
4. Pide apagar o desenchufar el equipo y escribir su nombre. Un «sí» no vale.

No hay `--force`.

#### Un Master que arranca no toma el mando a ciegas

Con S3 activado, al arrancar pregunta a su pareja:

| Qué encuentra | Qué hace |
| --- | --- |
| La reserva responde y no está al mando | Toma el mando, como siempre |
| La reserva está al mando | Se queda parado y propone `rejoin` |
| Nadie responde | **Se queda parado** hasta que una persona confirme en él que la reserva está apagada y no al mando |
| Tiene la marca «parado» | Se queda parado. Solo se quita hablando con la reserva, que entonces anula el código |

**El precio:** si reinicias el ASUS con el X280 apagado, hay que confirmarlo a mano. Es lo que evita que un equipo dado por muerto vuelva y mande a la vez. Sin S3 activado, nada de esto existe.

#### Si la reserva deja de responder

**Decidido: la forma sencilla.** El Master sigue y además:

- **Lo registra**, con la hora en que se pierde y en que vuelve. Lo enseñan `standby status`, `fusion doctor` y el panel, con lo que le falta a la reserva.
- **Reintenta** la conexión solo, cada vez más espaciado y como mucho cada minuto. Al volver, la reserva recibe lo que le falta.
- **Que la reserva no vea al Master no la deja promoverse.** Solo valen las tres formas de arriba, y `promote` dice desde cuándo no está al día.

Las dos formas que se compararon. Las dos cumplen R1 en el modelo de la sección 9:

| | **Sencilla** (elegida) | **Estricta** |
| --- | --- | --- |
| Se corta la conexión con la reserva | El activo sigue y avisa | A los 10 s deja de aceptar y enviar trabajos, hasta que vuelva o una persona confirme que está apagada |
| Muere el activo | Hay que usar el código o apagarlo | Basta `promote`, sin código ni apagar nada: a los 15 s la reserva sabe que el otro se ha parado |
| Depende de relojes | No | Sí, contando la suspensión |
| En tu casa | Un corte de Wi-Fi no para nada | **Un corte de Wi-Fi de más de 10 s pararía el ASUS** |

#### Recuperar el Master original

1. `rejoin` en el ASUS. No abre sus puertos a los Workers.
2. Guarda aparte su base (`divergente-<época>.sqlite3`) y enseña los trabajos que solo tenía él, con su estado.
3. Copia la base del activo y queda como reserva. **Nada se mezcla solo.**
4. Los trabajos que solo tenía él se pueden volver a enviar uno a uno desde esa lista. Para uno no idempotente que llegó a enviarse, avisa de que quizá ya se hizo.
5. Cuando está al día, `handover asus` le devuelve el mando.

### Segunda barrera

Si aun así una persona se equivoca, la época limita el daño: ningún Worker que haya visto la nueva obedece al Master antiguo, y este se para en cuanto habla con uno de ellos o con la reserva. R2 evita aceptar dos resultados de un trabajo al reunirse. **No evita** que un trabajo se ejecute dos veces.

### Modo automático

Tres votantes fijos: activo, reserva y un **testigo**, un Worker elegido que solo guarda votos.

1. El activo pide renovar su permiso cada 3 s. Si lo aceptan dos de tres, dura **15 s para los votantes y 10 s para él**, contados desde que lo pidió.
2. Sin renovarlo, deja de mandar **antes** de que otro pueda empezar.
3. Un votante no da su voto mientras el permiso que concedió siga vivo.
4. La reserva solo puede ganar si consta **al día** en la mayoría.
5. Cada voto se guarda en disco antes de contestar. Tras reiniciar, un votante espera 15 s antes de votar.
6. El tiempo se mide con `CLOCK_BOOTTIME`, que sí cuenta la suspensión, y el permiso se mira **justo antes** de cada envío, de aceptar un resultado y de firmar.

Al arrancar, un Master espera a la mayoría antes de abrir sus puertos.

**Con dos equipos, `enable --auto` se niega** y explica por qué: si dejan de verse, ninguno puede saber si el otro sigue vivo.

## 6. El estado

### Qué se copia

| Qué | Cómo |
| --- | --- |
| Base de datos | Copia inicial y después los cambios, según ocurren |
| `artifacts/` | Archivo a archivo, por SHA-256, solo lo que falta |
| Clave de la copia externa y ajustes del Master | Con la copia inicial, por el canal cifrado |
| `toolchains/`, `shared-cache/`, `calibration/` | **No**: se rehacen solos. Tras un cambio, compilar irá más lento un rato |
| **Clave de la CA** | **No** (sección 8) |

Orden de magnitud: la base del **laboratorio** ocupa 455 MB y sus archivos 2 GB **[Hecho]**. Por la Wi-Fi medida (9 MiB/s hacia el X280), la primera copia serían varios minutos.

### Cómo se copian los cambios

| Opción | Valoración |
| --- | --- |
| **Enviar el registro WAL de SQLite** (preferida) | Ve lo que escribe cualquier proceso, también las órdenes. Hay que controlar cuándo SQLite lo vacía |
| Copia entera cada pocos segundos | Lo más simple; con 455 MB no vale |
| Extensión de sesiones | Hay que engancharla en cada proceso que escribe |
| Que todo pase por el Master | Lo más limpio a la larga; obliga a rehacer todas las órdenes |

**Antes de comprometerse hace falta una prueba desechable** del envío del WAL con varios procesos escribiendo. Si no sale fiable, se vuelve a la cuarta opción, y este diseño cambia.

### La barrera

La copia va por detrás normalmente. En tres momentos **no se sigue hasta que la reserva confirma que lo tiene en disco**:

1. Antes de enviar un trabajo a un Worker (evita el riesgo de la sección 3).
2. Antes de decirle a un Worker que su resultado está guardado y puede borrarlo.
3. Antes de decir «en cola» a quien envía un trabajo.

Las confirmaciones se agrupan. Aun así cada trabajo espera al menos una ida y vuelta: con el RTT medido (4,5 a 109 ms), **S3 activado hará más lentos los trabajos cortos**. Hay que medirlo.

**Si la reserva no responde en 2 s,** el activo sigue solo y avisa: «sin reserva al día» (forma sencilla, sección 5). `fence` y `promote` dicen qué le falta a la reserva. En automático, antes tiene que apuntarlo en la mayoría, para que esa reserva no pueda ganar.

### Recuperación

- **Reserva atrasada:** recibe lo que falta, o una copia nueva si falta demasiado. No cuenta como al día hasta terminar.
- **Master antiguo que vuelve:** con `rejoin` (sección 5).
- **Copia dañada:** se comprueba cada tramo y, una vez al día, la base entera. Si no cuadra, deja de estar al día y se rehace.
- **Versiones:** se actualiza primero la reserva. Una con un esquema más viejo que el activo no puede tomar el mando; el Master ya se niega a abrir una base más nueva **[Hecho]**.
- `open_database` pasa a mirar quién manda: en la reserva, las órdenes que escriben se niegan y dicen cuál es el activo.

S3 **no sustituye a las copias de seguridad**: un borrado por error se copia igual de rápido.

## 7. Los trabajos

### Durante la caída

- El Worker sigue trabajando solo hasta un plazo: 120 s, como hoy. Con S3 se puede alargar (propuesta: 15 min en manual, para dar tiempo a parar el otro equipo), y **el dueño del Worker pone el máximo**.
- El Master nuevo espera siempre más que ese plazo antes de dar un trabajo por perdido, como hoy (150 frente a 120 s). Cuenta desde que toma el mando.
- Mientras tanto no se puede cancelar nada desde el Master. El dueño sí puede, en su equipo.

| Qué había | Qué pasa |
| --- | --- |
| En cola, y la reserva estaba al día | Se envía |
| En cola, la reserva **no** estaba al día, idempotente | Se envía, tras la espera |
| En cola, la reserva **no** estaba al día, no idempotente | **Retenido**: el Master anterior pudo enviarlo sin que la reserva lo sepa |
| En marcha, y el Worker vuelve | Sigue |
| En marcha, y el Worker no vuelve | Interrumpido. Se reintenta solo si es idempotente y quedan intentos |
| En marcha, el Worker no vuelve, la reserva no estaba al día y no es idempotente | **Retenido** |
| Acabado, sin confirmar | El Worker lo vuelve a entregar, con sus archivos |
| Lote | Siguen los trozos que faltan |
| Servicio, Ray, MPI | Se para, y se rearranca lo que tenga `restart` |
| Unidad de compilación | Se compila en local, como hoy |
| `fusion job wait` y similares | Se cortan: hay que repetirlos en el equipo activo |

**Retenido** quiere decir que no se envía hasta que lo decida una persona.

**Cuándo cuenta como «al día»:** solo con `handover`, o con un código de `fence` que lo diga. Con `promote --powered-off`, **nunca**: el activo puede haber seguido solo tras un corte, y la reserva no puede distinguirlo de un apagón. El precio: tras una emergencia, alguien tiene que revisar los trabajos no idempotentes que estaban en cola.

### Un solo resultado

Se puede ejecutar dos veces, pero solo se acepta una:

- **Identificador de intento** nuevo en cada envío. Viaja en la orden, en `JobResume` y en el final. Solo vale el del intento vigente.
- **El paso a «terminado» se hace una vez**, en una sola transacción que mira el intento, la época y que siga activo. Un segundo final no cambia nada y queda en el registro.
- **Archivos por su SHA-256:** recibirlos dos veces da lo mismo.
- **«Guardado»:** un mensaje nuevo del Master. Hasta recibirlo, el Worker conserva en disco el final y los archivos, con un tope de tiempo y espacio (propuesta: 24 h y 4 GiB). Si se llena, no acepta más trabajos con archivos; no borra lo pendiente.
- **La caché:** un resultado de un intento que no vale no se guarda ni confirma nada.

**Con versiones distintas.** Estos cambios llegan a todos, también sin S3, y el Master se actualiza antes que los Workers. Las dos reglas dependen de la versión del protocolo que acuerdan al conectar:

- **Worker antiguo:** su final llega sin identificador. El Master lo acepta como hoy: si el trabajo sigue activo en esa conexión. Solo es un error que falte si el Worker acordó la versión nueva.
- **Master antiguo:** nunca dirá «guardado». El Worker no lo espera y borra como hoy.

Los efectos fuera de Fusion (un correo, un pago) no se pueden deshacer. Un tipo así debe llevar `"idempotent": false`.

## 8. Confianza entre equipos

| Amenaza | Qué la para |
| --- | --- |
| Un Worker que se hace pasar por Master | Su certificado solo vale como cliente **[Hecho]**, y no está en la lista firmada |
| La reserva, robada o comprometida | No tiene la clave de la CA: no puede crear equipos ni cambiar la lista. Se la quita firmando una lista nueva. **Sí tenía una copia de los datos** |
| Una lista antigua repetida | Los Workers no aceptan una versión menor |
| Un Master antiguo | Su época es menor |
| Un anuncio mDNS falso | Solo es una pista: hay que demostrar la identidad, como hoy **[Hecho]** |
| Un testigo que miente | Puede impedir un cambio o, junto con la reserva, forzarlo. No puede mandar trabajos ni ver datos |

**La clave de la CA se queda en un equipo.** La reserva crea su propia clave y el Master le firma un certificado, renovado mientras están en contacto. Consecuencia: **tras un cambio de emergencia, la reserva reparte trabajos, pero no empareja equipos nuevos, no actualiza Workers y no cambia la lista** hasta que el dueño traiga la clave. Puede traerla de la copia cifrada que ya existe (`fusion master offsite`), con su clave escrita a mano.

La alternativa, copiar la CA a la reserva, es más cómoda y duplica el riesgo. No la recomiendo.

**Aviso aparte:** los certificados de los Workers duran un año y no se renuevan solos (hoja de ruta, fase 1). S3 no lo arregla, y sin la clave de la CA tampoco se podría.

## 9. Un solo Master

- Sin `standby enable` no hay lista, época, barrera ni testigo. No se abre ningún puerto ni se espera a nadie.
- La única diferencia será la de los arreglos previos: el identificador de intento y el mensaje «guardado», que con un solo Master se manda cuando los archivos y el final están **forzados a su disco** (`fsync`). Eso cuesta algo por archivo: hay que medirlo (L7).
- `standby disable` vuelve a este estado, y quita a la reserva de la lista firmada. **Necesita hablar con ella** para que quede anotado en su disco. Si se ha perdido para siempre, una persona tiene que confirmarlo: si luego apareciera, no debe promoverse. Este caso no está en el modelo. Un Worker que ha visto una época la conserva; el Master sigue con ella.
- **Workers antiguos:** no entienden la época y obedecerían a un Master antiguo. Por eso `standby enable` se niega si hay alguno, y dice cuáles actualizar. Sin S3 siguen funcionando.

### Lo comprobado con un modelo

`target/rm/s3/model.py` recorre los casos del modo automático: cortes, reinicios, suspensiones, votos a medias y copias atrasadas. Comprueba que nunca hay dos activos y que quien manda tiene todo lo confirmado.

**Con todas las reglas, ningún fallo:**

| Tamaño (épocas, cambios confirmados, largo del registro) | Recorrido | ¿Todos los casos? |
| --- | --- | --- |
| 2, 1, 1 | 283 526 estados | **Sí** |
| 2, 1, 2 | 608 164 estados | **Sí** |
| 3, 1, 1 | 2 484 069 estados | No: se paró por tiempo |
| 3, 2, 2 | 3 324 823 estados | No: se paró por tiempo |
| 6, 4, 4 | 53 592 recorridos al azar de 120 pasos, con 69 950 cambios de mando | No: es una muestra |

**Quitando una regla cada vez, siempre falla**, así que las seis hacen falta:

| Regla quitada | Qué pasa |
| --- | --- |
| Reloj que cuenta la suspensión | Dos activos |
| Permiso más corto para el activo que para los votantes | Dos activos |
| Esperar 15 s tras reiniciar un votante | Dos activos |
| No votar con un permiso vivo | Dos activos |
| Exigir que la reserva esté al día | El nuevo activo no tiene algo confirmado |
| Apuntar en la mayoría que se sigue sin reserva | El nuevo activo no tiene algo confirmado |

**El cambio manual** tiene su propio modelo, `target/rm/s3/manual.py`: dos equipos con cortes de corriente, arranques, suspensiones, mensajes a medias y lo que hace una persona. Recorrió **todos** los casos hasta 7 épocas sin encontrar dos activos: 9276 estados en la forma sencilla y 8776 en la estricta. Quitando una regla:

| Qué se cambia | Forma | Resultado |
| --- | --- | --- |
| Promover porque «no contesta» | Sencilla | Dos activos |
| Arrancar sin preguntar | Las dos | Dos activos |
| Quitar la marca «parado» sin hablar con la reserva | Las dos | Dos activos |
| Que el activo siga solo aunque su plazo venza | Estricta | Dos activos |
| Fiarse del plazo tras reiniciar la reserva | Estricta | Dos activos |
| Decir que un equipo está apagado, y que no lo esté | Las dos | **Dos activos** |

La última fila es el límite de todo esto: con dos equipos, ningún programa puede distinguir un equipo apagado de uno sin red.

**Es un modelo del diseño, no una prueba de Fusion.** Trata cada ronda de mensajes como un solo paso y no incluye relojes que van a distinta velocidad, discos que mienten ni los trabajos. No sustituye a las pruebas en los equipos.

## 10. Dependencias con la Fase 7

| N.º | Dependencia | Qué hacer |
| --- | --- | --- |
| D1 | El trozo con sus propios archivos (7c) y el identificador de intento (S3) cambian las mismas tablas y el mismo código del Master | Primero el intento, luego 7c |
| D2 | Los Masters necesitan las mismas fichas para partir y juntar | Las fichas del Master van en la base: se copian solas |
| D3 | Un lote a medias al cambiar de Master | Guarda la huella de su ficha, y partir es repetible |
| D4 | Juntar a medias al cambiar de Master | Es repetible y solo escribe al final |
| D5 | S3 decide qué repetir según `idempotent` | Obligatorio en las fichas |
| D6 | `blocks` crea muchos archivos que hay que copiar | Medir la barrera con lotes reales antes de fijar los topes |
| D7 | Los dos añaden campos al protocolo | S3 necesita una versión nueva; las fichas, solo un campo. Publicarlos en versiones distintas |
| D8 | La autorización de una ficha es de cada Worker | S3 no la copia ni la toca: un Master nuevo no gana permisos |

**No dependen de S3:** el aislamiento efectivo (7.0) y leer y ejecutar fichas en el Worker (7a). **S3 no depende de las fichas** en nada.

### Orden aceptado (24-12-2026)

| Paso | Qué | Por qué ahí |
| --- | --- | --- |
| 1 | **7.0** Aislamiento efectivo | Protege lo que ya existe |
| 2 | **S3-0** Arreglos previos: intento; «guardado», con `fsync` de los archivos recibidos; plazos que cuentan la suspensión; retener lo dudoso tras `restore` | Corrige fallos de hoy; lo necesitan los dos diseños |
| 3 | **7a** y **7b** Fichas en el Worker, y su huella en el Master | No tocan el estado del Master |
| 4 | Prueba desechable del envío del WAL | Decide si S3 sigue como está escrito |
| 5 | **7c–7e** Partir y juntar, y laboratorio | Ya sobre el identificador de intento |
| 6 | **S3-1** Reserva y cambio manual | |
| 7 | **S3-2** Automático | Solo si hay tres equipos fijos |

## 11. Pruebas y criterios

### Automáticas

| N.º | Prueba | Pasa si |
| --- | --- | --- |
| S1 | Los dos modelos, en el repositorio, también con las variantes rotas | Las reglas aguantan **y cada variante rota falla** |
| S2 | Dos Masters y tres Workers en un equipo, con cortes, muertes y pausas al azar, con semilla repetible | R1–R4 en todas las ejecuciones |
| S3 | Matar el activo en cada paso: antes y después de la barrera, del envío, del final y de «guardado» | Un resultado por trabajo; ninguno no idempotente repetido |
| S4 | Un final repetido, tardío, de otro intento o de otra época | Se ignora y queda escrito |
| S5 | Lista falsificada, antigua o firmada por otra clave; un Worker como Master | Rechazo |
| S6 | Copia: cortes a mitad, tramo dañado, varios procesos escribiendo, disco lleno | La reserva acaba igual que el activo, o dice que no está al día |
| S7 | Un activo suspendido más que su permiso (reloj simulado) | No manda nada al despertar |
| S8 | **Sin activar S3**: los 440 tests de hoy y recuento de mensajes y escrituras | Ninguno de más, salvo los de S3-0 |
| S9 | Ida y vuelta: activar, cambiar, volver y desactivar | Todo como al principio |
| S10 | Versiones mezcladas. Con S3: reserva más vieja, Worker antiguo. Sin S3: Worker antiguo con Master nuevo, y al revés | Con S3, se niega y dice qué actualizar. Sin S3, los trabajos terminan como hoy y no se acumulan archivos |
| S11 | Promover sin prueba: código falso, repetido, de otra época o de otra reserva; `--powered-off` con el activo encendido, o conectado solo a un Worker | Se niega siempre |
| S12 | Tras `fence`: reiniciar, arrancar el Master, `fusion job submit`, `retry` y el panel | Nada se acepta ni se envía |
| S13 | Matar `fence` en cada paso | Nunca sale el código sin la marca ya en disco |
| S14 | Recuperar una copia de una época anterior, con la reserva y los Workers en una mayor; también si un Worker aparece después | Los Workers aceptan al Master recuperado tras la confirmación, y nunca hay dos al mando |
| S15 | Cortar la reserva, enviar un trabajo no idempotente, apagar el activo y `promote --powered-off`, con ese Worker sin red | El trabajo queda retenido: no se envía a otro |
| S16 | Perder la reserva un rato, con trabajos en marcha | El Master no para nada; queda registrado; la reserva se pone al día sola, y mientras tanto no puede promoverse por no ver al Master |

### En los equipos, en sesión de laboratorio

| N.º | Prueba | Pasa si (propuesta) |
| --- | --- | --- |
| L1 | Cambio ordenado con trabajos en marcha, 20 veces | 0 trabajos perdidos o repetidos; menos de 10 s |
| L2 | **Cortar la corriente** del activo, y `promote --powered-off`, 10 veces | 0 confirmados perdidos; 0 no idempotentes repetidos |
| L3 | Cortar solo la red del activo. `promote --powered-off` sin apagarlo; después, `fence` y su código | Se niega mientras algún Worker le vea. Con el código, promueve. **Nunca dos aceptando trabajos** |
| L4 | Cerrar la tapa del activo 10 min y abrirla | No manda nada al volver |
| L5 | Ciclo entero, 5 veces: activar, promover, `rejoin` con trabajos que solo tenía él, `handover` de vuelta | Los enseña, no los mezcla; al final manda el original y no falta nada |
| L6 | Coste de la barrera en trabajos cortos, por cable y por Wi-Fi | Medido y publicado. **Sin umbral** hasta tener datos |
| L7 | Coste **sin** S3, antes y después | Dentro del ruido (±5 %) |
| L8 | Una semana de uso normal con la reserva puesta | Sin quedarse atrasada sin avisar |
| L9 | Automático: L1–L4 con tres equipos | R1 siempre |

**S3-1 se cierra** con S1–S16 y L1–L8. **S3-2**, además, con L9. Las automáticas solas no cierran nada.

## 12. Decisiones

**Tomadas el 24-12-2026:** el orden de la sección 10; empezar por el modo manual; no promover la reserva sin asegurarse de que el Master anterior está parado o aislado.

También el 24-12-2026:

- **La clave de la CA, fuera de la reserva.** La reserva manda sin ella; emparejar, renovar certificados y cambiar la lista esperan a recuperar el equipo que la tiene.
- **Si la reserva no responde, forma sencilla:** el Master sigue y avisa. Fusion no se para por perder la reserva.

No queda ninguna decisión pendiente antes de la prueba desechable del WAL.

## 13. Dudas

- **El envío del WAL no está probado con Fusion.** Es la mayor incógnita, y decide el tamaño del trabajo.
- `promote --powered-off` se fía de una persona. Se puede poner difícil equivocarse, no imposible.
- Los plazos (3, 10 y 15 s; 2 s; 15 min; 24 h) son razonables sobre el papel, no medidos. La Wi-Fi de casa corta a veces: el 24-12 el router echó a los dos equipos a la vez.
- Copiar los archivos grandes compite con los propios trabajos por la red.
- Si el equipo de reserva también es Worker, le quita disco y red a su dueño. Habrá que ponerle límites.
