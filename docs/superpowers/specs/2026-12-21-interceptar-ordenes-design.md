# Diseño: interceptar órdenes de cualquier programa (FCM A3)

21-12-2026. Parte del [gestor de núcleos](../../gestor-de-nucleos.md), técnica A3.

## Para qué

Que un script o programa que ya existe reparta entre los Workers las órdenes que lanza muchas veces (comprimir, convertir imágenes, vídeo, audio, scripts de Python…), sin tocarlo. Tiene que servir para **todo tipo de programas**, sin preparar nada por programa en el cliente. Es la generalización de lo que `fusion build` ya hace con `cc`/`gcc`.

## Objetivos

- `fusion run --intercept PROG[,PROG…] -- ORDEN [ARGS…]`: ejecuta ORDEN, y cada llamada que haga a uno de esos programas puede ir a un Worker.
- Cada llamada devuelve **lo mismo que en local**: código de salida, stdout, stderr y archivos escritos.
- **Nunca un resultado equivocado:** un programa solo se ejecuta fuera cuando sus resultados han coincidido varias veces con los de local.
- **Nunca falla por culpa de Fusion:** si algo sale mal fuera, la llamada se repite en local.
- Al terminar, un resumen como el de `fusion build`: llamadas fuera, en local, y por qué.

## Fuera de alcance (no se hace ahora)

- Ver los archivos del cliente bajo demanda (opción 3 del brainstorming, con FUSE). Puede venir después para lo que esta opción deje en local.
- Espiar qué abre el programa (strace).
- Comparadores declarados (salidas equivalentes pero con bytes distintos). Hasta entonces, esos programas se quedan en local.
- Lanzar desde un equipo que no sea el Master (hoy `--file` lee los archivos en el Master).
- Paralelizar un script que lanza las órdenes de una en una: eso no lo arregla interceptar.

## Lo que haría que fuese un fracaso aunque funcione

- Un archivo equivocado o que falta, sin aviso.
- Un script más lento que sin Fusion de forma clara (las llamadas cortas no compensan: X9 dice que fuera solo merece la pena desde alrededor de 1 s).
- Que el script note algo distinto: otro código de salida, mensajes cambiados, archivos en otro sitio.
- Que un Worker ejecute un programa que su dueño no ha declarado.

## Restricciones

- **Seguridad, sin excepción:** un Worker solo ejecuta programas declarados en su `job-types.json`. Para interceptar `PROG`, cada Worker que lo vaya a ejecutar necesita un tipo llamado `PROG` con `"files": true`, `"sandbox": true` y `"allow_args": true`. Sin ese tipo en ningún Worker, la llamada va a local.
- En el Worker el trabajo ve `in/` (solo lectura) y `out/` (escritura), y solo vuelve lo que queda en `out/` ([tipos de trabajo](../../tipos-de-trabajo.md), sección 5).
- Un trabajo de Fusion añade de 36 a 137 ms, más el envío de los archivos (X9).
- Mismo binario `fusion` (como `masquerade_call` en `crates/fusion-build/src/lib.rs`).

## Opciones que se valoraron

1. **Deducir los archivos de los argumentos y comprobar** (elegida por el usuario). Barata, reutiliza la caja, los archivos y la idea de calificación de la 1c; no da resultados equivocados porque compara antes de fiarse. Deja en local los programas que leen cosas que no aparecen en sus argumentos.
2. Espiar qué abre el programa la primera vez. Acierta más, pero lo aprendido no vale si otra llamada usa otros archivos, y vigilar ralentiza.
3. Que el Worker vea los archivos del cliente bajo demanda. La más general, pero mucho trabajo, FUSE en los Workers y lenta con muchos archivos pequeños.

## Cómo funciona

### 1. Arranque

`fusion run` crea una carpeta temporal con un enlace por programa (`xz` → el binario `fusion`), la pone al principio del `PATH` y pasa en el entorno la carpeta y la lista. Al arrancar, `fusion` mira su `argv[0]`: si es uno de los programas interceptados (y la variable está puesta), actúa como **intermediario** de esa llamada. El programa real se busca en el `PATH` saltándose esa carpeta (como `MASQUERADE_ENV`).

### 2. Cada llamada: decidir si puede ir fuera

Va a local, sin intentarlo fuera, si:
- stdin no es una terminal ni `/dev/null` (lee de una tubería o de un archivo);
- algún argumento es una carpeta;
- el programa está en **local fijo** (ver 4) o ningún Worker conectado tiene su tipo;
- el programa aún no compensa (ver 5).

### 3. Argumentos y archivos

Cada argumento (y la parte de después del `=` en `--opción=valor`):
- **nombra un archivo que existe** → entrada: se envía con `--file RUTA=NOMBRE` y en el argumento se pone `in/NOMBRE`. Nombres únicos si dos archivos se llaman igual.
- **no existe, pero su carpeta sí y parece una ruta** (lleva `/` o una extensión) → salida posible: en el argumento se pone `out/NOMBRE`; si el trabajo la crea, se copia a la ruta original al acabar.
- lo demás se deja igual.

Si el programa escribe en otro sitio (por ejemplo, junto a su entrada, que está en `in/` de solo lectura), fallará fuera y se repetirá en local (ver 4).

### 4. Ejecutar, comprobar y fiarse

- El trabajo se envía como uno normal del tipo `PROG` y el intermediario espera a que acabe. stdout y stderr se reproducen tal cual, cada uno por su lado.
- **Fuera falla (código distinto de 0, o error de Fusion):** se repite en local y vale lo de local. Es seguro porque fuera corrió en la caja, sin tocar nada del cliente.
- **Calificación**, por programa y Worker: mientras no tenga **3 coincidencias**, cada llamada se ejecuta fuera **y** en local. Vale siempre lo de local, y se comparan código de salida, stdout, stderr y los bytes de cada archivo de salida. Con 3 coincidencias seguidas, ese programa en ese Worker queda **calificado** y sus llamadas van solo fuera.
- **Entorno:** el trabajo fuera no recibe las variables de entorno del cliente, y algunas cambian el resultado (`XZ_OPT`, `ZSTD_CLEVEL`…). Por eso la calificación guarda también una huella del entorno (todas las variables menos las que cambian solas: `PWD`, `OLDPWD`, `SHLVL`, `_` y las `FUSION_*`). Si una llamada tiene otro entorno, vuelve a calificarse (fuera y en local) antes de ir solo fuera. *(Decisión del diseño.)*
- **Una sola diferencia** → el programa queda en **local fijo** para siempre, y el resumen dice por qué. Se puede borrar a mano (`fusion run --forget PROG`).
- El historial se guarda en la carpeta de datos de Fusion del usuario (un archivo pequeño, con escritura atómica, porque varias llamadas escriben a la vez).

### 5. Que compense

Se guarda la duración de cada llamada en local y fuera. Si, para un programa calificado, la mediana fuera es mayor que en local, sus llamadas van a local. Durante la calificación ya hay datos de los dos lados.

### 6. Resumen

Al acabar ORDEN: llamadas por programa, fuera / en local / en calificación, motivos de local (tubería, carpeta, sin tipo, diferencia, no compensa, falló fuera) y el tiempo total. `fusion run` sale con el código de ORDEN.

## Lo que decide quien lo construya

- Dónde va el código (lo natural: un módulo nuevo en `fusion-build` junto a `masquerade_call`, y la orden en `fusion-cli`).
- Cómo enviar y esperar el trabajo desde el intermediario (reutilizar lo que usan `fusion job submit` y `fusion job fetch`).
- Cómo reproducir stdout y stderr byte a byte desde los registros del trabajo.
- Formato del historial.
- El plazo máximo de cada trabajo: el del tipo en el Worker; si se pasa, la llamada se repite en local.
- Tests: clasificación de argumentos, la regla de calificación y la caída a local con un Worker falso; prueba en los equipos con al menos un programa que pase (p. ej. `zstd -o`) y otro que se quede en local (p. ej. `gzip`, que escribe junto a la entrada).

## Riesgos conocidos

- Programas que cambian sus bytes con el nombre del archivo o la hora (`gzip` guarda el nombre y la fecha): no calificarán y se quedarán en local. Correcto, pero sin ganancia.
- El mismo programa con versión distinta en dos Workers: la calificación es por Worker, así que cada uno se comprueba por su cuenta.
- Durante la calificación cada llamada cuesta el doble.
- Solo desde el Master.
