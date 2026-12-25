# Inicio rápido

*[English](en/quickstart.md)*

De cero a tener dos equipos trabajando juntos, en unos 10 minutos. Si algo
falla, mira [Si algo no funciona](#si-algo-no-funciona) al final.

## Qué vas a montar

- **Un Master**: el equipo que reparte el trabajo y guarda el estado. Elige
  uno que esté encendido a menudo.
- **Uno o más Workers**: los equipos que prestan su CPU. El propio Master
  puede ser también Worker.

Cada equipo necesita Linux de 64 bits (x86_64) con glibc 2.34 o más nueva:
Ubuntu 22.04, Debian 12, Fedora 35 o cualquiera más reciente.

## 1. Instala Fusion en cada equipo

Con el `.deb` (Debian, Ubuntu, Pop!_OS, Mint):

```bash
sudo apt install ./fusion_0.1.7_amd64.deb
```

En cualquier otra distribución, con el `.tar.gz` (se instala en `~/.local`,
sin `sudo`):

```bash
tar xzf fusion-0.1.7-x86_64.tar.gz
fusion-0.1.7-x86_64/install.sh
```

Si al final te dice que añadas `~/.local/bin` al `PATH`, hazlo (o abre una
terminal nueva) para poder escribir `fusion` a secas.

Comprueba el equipo:

```bash
fusion doctor
```

Las líneas con `✘` hay que arreglarlas antes de seguir; las que tienen `!`
son avisos, y debajo de cada una pone qué hacer.

## 2. Pon en marcha el Master

En el equipo que hará de Master:

```bash
fusion master install --dashboard
```

Queda como servicio: arranca con tu sesión y se reinicia solo si se para.
`--dashboard` enciende el panel; ábrelo con la aplicación **Fusion** del menú
(o en el navegador, en `http://127.0.0.1:50055`).

Si el equipo tiene cortafuegos (`fusion doctor` lo dice), deja pasar a los
Workers de tu red. Con ufw, por ejemplo:

```bash
sudo ufw allow from 192.168.1.0/24 to any port 50051:50054 proto tcp
sudo ufw allow from 192.168.1.0/24 to any port 5353 proto udp
```

(Cambia `192.168.1.0/24` por tu red.)

## 3. Añade un Worker

**En el Master**, pide un código de un solo uso:

```bash
fusion master pair
```

Muestra algo como `Código de emparejamiento: 482-913` y espera. El código vale 10
minutos.

**En el Worker**, empareja y escribe el código cuando te lo pida:

```bash
fusion worker join
```

Encuentra el Master solo por la red local. Si no lo encuentra (algunas redes
Wi-Fi lo bloquean), dale su IP: `fusion worker join 192.168.1.13`.

Cuando diga que está conectado y esperando trabajos, páralo con `Ctrl+C` y
déjalo como servicio:

```bash
fusion worker install                   # o: fusion worker install 192.168.1.13
```

Usa las mismas opciones que le diste a `worker join` (la IP, si la pusiste).
Repite este paso en cada Worker. Cada uno sale con el nombre de su equipo;
`--name` le pone otro (solo al emparejar).

Para que el Master también trabaje, haz lo mismo en el propio Master, con una
carpeta de datos aparte (la del Master no vale: se niega, para no borrar
archivos del Master):

```bash
fusion worker join 127.0.0.1 --data-dir ~/.local/share/fusion-worker
fusion worker install 127.0.0.1 --data-dir ~/.local/share/fusion-worker
```

## 4. Comprueba que funciona

En el Master:

```bash
fusion nodes list                       # cada Worker, "conectado"
fusion job submit echo hola             # el Master elige un Worker
fusion job list                         # el trabajo, "completed"
fusion job logs <ID del trabajo>        # "hola"
```

En el panel verás los equipos, lo que presta cada uno y los trabajos.

## 5. Que siga funcionando sin abrir sesión

Por defecto, los servicios se paran al cerrar tu sesión y vuelven al
abrirla. Para que sigan siempre, también tras reiniciar sin entrar, en cada
equipo:

```bash
loginctl enable-linger $USER
```

Y ya está. Lo siguiente: compilar con Fusion (`fusion build -- make`),
renderizar con Blender (`fusion render`) o registrar tus propios programas.
Lo tienes todo en el [README](../README.md#7-uso).

Para cambiar después una opción (memoria, CPUs, panel…), mira los [ajustes](configuracion.md).

## Actualizar, volver atrás y desinstalar

- **Actualizar:** instala el paquete nuevo igual que el primero. Con
  `install.sh`, los servicios se reinician solos con la versión nueva; con el
  `.deb`, reinícialos: `systemctl --user restart fusion-master fusion-worker`.
  Actualiza primero el Master y después los Workers.
- **Actualizar los Workers desde el Master:** con el Master ya actualizado,
  `fusion master update-workers` les da su programa, firmado con la CA del
  Master, de uno en uno: deja de mandarle trabajo, espera a que acabe lo que
  tiene, lo actualiza, comprueba que vuelve y sigue con el siguiente. Si uno
  falla, para ahí. Solo vale para Workers instalados con `install.sh` (el
  `.deb` está en `/usr/bin`, que el usuario no puede cambiar: lo dice y lo
  salta). En un Worker, `fusion worker rollback` vuelve al programa anterior.
- **Volver atrás:** `install.sh --rollback` vuelve a la versión que había
  antes de la última actualización. Con el `.deb`, instala el `.deb` anterior.
- **Desinstalar:** primero los servicios (`fusion worker uninstall`,
  `fusion master uninstall`), después los programas (`install.sh --uninstall`
  o `sudo apt remove fusion`). Tus datos quedan en `~/.local/share/fusion`;
  bórralos a mano si ya no los quieres.

## Que el Master se actualice solo

Si el Master está instalado con `install.sh` (en `~/.local`, no con el `.deb`)
y como servicio, puede instalar solo cada versión nueva que se publique en
GitHub:

```bash
fusion master auto-update on      # off lo apaga; sin nada dice cómo está
```

Busca 2 minutos después de arrancar y luego cada 3 horas. Solo instala una
versión firmada con la clave de las versiones de Fusion: comprueba la firma y
la suma de cada paquete antes de tocar nada. La instala con su `install.sh`
(que guarda la anterior para `install.sh --rollback`) y se reinicia. Cada 5
minutos da su versión, de uno en uno como `fusion master update-workers`, a
los Workers conectados que tengan una más vieja; uno que estaba apagado se
actualiza al volver.

Para publicar una versión: sube el número en todos los `Cargo.toml`, haz commit y
`git tag vX.Y.Z && git push --tags`. GitHub crea los paquetes y la release.

## Una copia del Master en otro equipo

Si el equipo del Master se rompe, se pierde su base de datos y su CA (sin
ella, hay que volver a emparejar todos los Workers). Para guardar una copia
cifrada en un Worker, una vez al día:

```bash
fusion master offsite enable t410    # el nombre o el ID del Worker
```

La primera vez muestra la **clave de recuperación**: apúntala fuera del
Master (por ejemplo, en un gestor de contraseñas). Sin ella nadie puede abrir
las copias, tampoco el Worker que las guarda. `fusion master offsite status`
dice cuándo se guardó la última; `fusion master offsite key` vuelve a mostrar
la clave. El Worker guarda las tres últimas en
`~/.local/share/fusion/master-copies` (o en su `--data-dir`).

Para recuperar el Master en un equipo nuevo: instala Fusion, copia allí la
última copia y, con el Master parado:

```bash
fusion master offsite restore fusion-master-….s2 --key LA-CLAVE
```

Después arranca el Master: los Workers se conectan a él como antes. Los
trabajos que esperaban en la copia y no se pueden repetir quedan
interrumpidos, porque quizá ya se hicieron: `fusion job retry` los envía.

## Si algo no funciona

Empieza siempre por `fusion doctor`, en el Worker y en el Master: revisa el
equipo sin cambiar nada y dice qué hacer. Los registros de un servicio se
ven con:

```bash
journalctl --user -u fusion-worker -n 50       # o fusion-master
```

| Lo que ves | Qué pasa y qué hacer |
| --- | --- |
| `worker join` no encuentra el Master | La red no deja pasar mDNS (es habitual en Wi-Fi de invitados o con cortafuegos). Dale la IP del Master: `fusion worker join 192.168.1.13`. Si tampoco conecta, abre los puertos en el Master (paso 2). |
| El código no vale | Caduca a los 10 minutos, sirve para un solo Worker y se anula al tercer intento fallido o al pedir otro. Pide uno nuevo con `fusion master pair`. |
| `fusion worker install` dice que no está emparejado | Primero `fusion worker join` hasta que conecte, después `Ctrl+C` y `install` (paso 3). |
| `install` rechaza una opción | Tiene una errata; el mensaje propone la buena. No se ha instalado nada. |
| El Worker no sale `conectado` en `nodes list` | El Worker está parado o no llega al Master. En el Worker: `fusion doctor`; mira si el servicio está en marcha y si llega a su Master. |
| El Worker rechaza todos los trabajos | No puede limitar lo que usan (cgroups). `fusion doctor` en ese Worker dice qué falta. |
| Un trabajo se queda en la cola | Ningún Worker conectado tiene ese tipo de trabajo o sitio en su presupuesto. `fusion job show <ID>` dice por qué. |
| Los Workers desaparecen al cerrar la sesión | Falta el paso 5 (`loginctl enable-linger $USER`). |
| La ventana Fusion dice "Buscando Fusion en este equipo…" | En ese equipo no hay ningún panel encendido. En el Master: `fusion master install --dashboard`. En un equipo con solo un Worker, el panel se enciende solo; si no, quita `--no-dashboard` de sus opciones o mira si otro programa usa el puerto 50056 (`journalctl --user -u fusion-worker`). |
| `fusion doctor` dice que el servicio usa otro `fusion` | Hay dos instalaciones (por ejemplo, el `.deb` y el `.tar.gz`). Vuelve a hacer `fusion worker install` (o `master install`) con el `fusion` que quieras conservar y desinstala el otro. |
| Tras actualizar, un Worker no conecta | Actualiza primero el Master: un Worker nuevo no entiende a un Master antiguo. |
| `revoked` | El Master expulsó ese Worker. Para volver a usarlo hay que emparejarlo como nuevo ([README](../README.md#emparejar-y-gestionar-equipos)). |
| No compila para otros | Necesita bubblewrap (`sudo apt install bubblewrap`); `fusion doctor` lo comprueba. |

Si nada de esto lo resuelve, abre una incidencia con la salida de
`fusion doctor` y las últimas líneas de `journalctl`.
