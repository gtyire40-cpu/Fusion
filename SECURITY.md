# Seguridad

*English: [SECURITY.en.md](SECURITY.en.md)*

Fusion ejecuta trabajos en equipos remotos y debe tratar esa ejecución como
ejecución remota de código controlada. Este documento explica cómo reportar
un problema, qué protege Fusion y qué no.

## Reportar una vulnerabilidad

**No abras un issue público para vulnerabilidades.**

- Usa los avisos privados de GitHub: pestaña **Security** del repositorio →
  **Report a vulnerability**.
- Si esa opción no aparece, escribe al responsable del proyecto por el correo
  que figura en su perfil de GitHub y espera respuesta antes de publicar nada.

Incluye:

- Descripción del problema y posible impacto.
- Pasos para reproducirlo.
- Versión o commit afectado, y la versión del protocolo que negocian los
  nodos (`Protocol version:` en la salida del Worker).
- Distribución, núcleo y configuración (por ejemplo, si el Worker usa
  cgroups, `--allow-unlimited` o `--compile-units`).
- Prueba o registro que ayude a confirmar el fallo.

Tras recibir el reporte se confirmará la recepción y se acordará una solución
coordinada antes de publicar detalles.

## Versiones soportadas

Fusion está en desarrollo (versiones 0.x). Solo se corrigen fallos en la
última versión publicada y en la rama `main`.

## Modelo de seguridad

Fusion está pensado para una **red local** con equipos de un mismo dueño o de
personas que confían entre sí (casa, laboratorio, aula). No está pensado para
exponerse a internet.

### Qué protege

- **Identidad de cada nodo.** El Master tiene su propia autoridad de
  certificados. Master y Workers se autentican mutuamente con mTLS, y un Worker
  solo acepta al Master cuya CA guardó al emparejarse. Descubrir un Master
  por mDNS no concede ningún permiso.
- **Emparejamiento.** El código corto (`fusion master pair`) se protege con
  SPAKE2: el código nunca viaja por la red, sirve una sola vez, caduca a los
  10 minutos y se invalida tras 3 intentos fallidos. El flujo original exige
  comprobar la huella de la CA y aprobar al Worker a mano.
- **Revocación.** `fusion master revoke` expulsa a un Worker de todas las
  operaciones al momento, y su identidad sigue bloqueada después de
  `fusion master forget`.
- **Qué se ejecuta en un Worker.** El Master solo nombra un tipo de trabajo; el
  Worker decide qué programa corresponde a cada tipo (`job-types.json`), sin
  shell, y se niega a ejecutarse como root salvo con `--allow-root`.
- **Límites.** Cada trabajo corre en su propio cgroup v2 con límites de
  memoria, CPU y procesos, dentro de un presupuesto total del Worker. Si los
  límites no se pueden aplicar, el Worker rechaza los trabajos salvo con
  `--allow-unlimited`.
- **Compilación para otros.** Solo si el dueño del Worker lo activa
  (`--compile-units`). Cada unidad se compila en un sandbox de bubblewrap sin
  red, con el paquete del compilador como único sistema de ficheros, un
  directorio temporal propio y los límites del cgroup. El paquete se verifica
  por su SHA-256 y solo se descarga del Master emparejado. El Worker rechaza
  las opciones que nombran ficheros, cargan código (`-fplugin`, `-B`,
  `-specs`, `@fichero`) o escriben salidas extra.
- **La caja de los trabajos.** Un tipo con `"sandbox": true` corre con
  bubblewrap: sin red (o solo en la red privada de su servicio), con el sistema
  en solo lectura y sin ver las carpetas personales ni los datos del Worker.
- **Actualizaciones.** `fusion master auto-update` solo instala versiones
  firmadas con la clave de las versiones de Fusion, y comprueba la firma y la
  suma de cada paquete antes de tocar nada. `fusion master update-workers`
  envía a los Workers un programa firmado por la CA del Master.
- **Copia del Master en otro equipo.** `fusion master offsite` guarda la copia
  cifrada; el Worker que la guarda no puede abrirla sin la clave de
  recuperación.
- **Caché de compilación.** Es local, privada del usuario (`0700`), y solo
  devuelve un resultado si su huella coincide exactamente: compilador,
  opciones y código preprocesado.

### Qué no protege (límites conocidos)

- **El Master es de confianza para sus Workers.** Un Master comprometido puede
  pedir cualquier tipo de trabajo registrado en sus Workers, dentro de sus
  límites y del sandbox.
- **Confidencialidad del código al compilar en otro equipo.** Una unidad de
  compilación lleva el código fuente ya preprocesado. El Worker que la compila
  puede leerlo. Activa `--compile-units` solo en equipos de confianza.
- **Workers sin sandbox o sin límites.** Con `--allow-unlimited` los trabajos
  no tienen límites. Si el sistema no permite espacios de nombres de usuario,
  el Worker no acepta unidades de compilación.
- **mDNS revela presencia.** El anuncio `_fusion._tcp` muestra en la red local
  que hay un Master y el inicio de la huella de su CA (no secreta). Se
  desactiva con `--no-mdns`.
- **El puerto de emparejamiento por código no usa TLS.** El intercambio SPAKE2
  lo protege por sí mismo; un atacante en la red solo puede gastar intentos
  del código.
- **La clave privada de la CA** está en el directorio de datos del Master
  (`ca-key.pem`). Quien pueda leerla puede suplantar al Master: protege ese
  directorio y sus copias.
- **Sin cifrado del estado en disco.** La base de datos del Master y los
  resultados de los trabajos se guardan sin cifrar (salvo la copia de
  `offsite`).

## Para quien contribuye

Los cambios de seguridad siguen las reglas de [CONTRIBUTING.md](CONTRIBUTING.md):
no debilitar la validación TLS ni la autenticación mutua, no aceptar
certificados arbitrarios y mantener la compatibilidad con los nodos ya
emparejados.
