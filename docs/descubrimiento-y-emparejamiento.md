# Descubrimiento y emparejamiento

*English: [en/discovery-and-pairing.md](en/discovery-and-pairing.md)*

Cómo un Worker encuentra al Master en la red y se empareja con un código corto, sin escribir IPs ni configurar nada. Cómo se usa: [README](../README.md) y [inicio rápido](inicio-rapido.md). Este documento explica cómo funciona por dentro.

```
Master:  fusion master start
Master:  fusion master pair       → "Código: 482-913 (válido 10 min, un solo uso)"
Worker:  fusion worker join       → encuentra el Master, pide el código y queda emparejado
Worker (siguientes veces): fusion worker join   → se conecta solo, aunque cambie la IP
```

Principios:
- mDNS en todas las interfaces compatibles.
- Cable Ethernet directo sin DHCP, mediante IPv6 de enlace local.
- La identidad del Master no depende de su IP.
- Código corto de un solo uso, con caducidad y límite de intentos.
- Los Workers ya autorizados se reconectan solos.
- **Descubrir no autoriza nunca.**

## 1. Identidad del Master

- El Master tiene su propia CA (autofirmada, 10 años), guardada en su carpeta de datos.
- Su certificado TLS lleva siempre el nombre fijo **`fusion-master`**, más `--advertise-host` (si se indica) y todas sus IPs locales que no son de loopback.
- Los Workers conectan con el nombre `fusion-master`. La seguridad no depende del nombre: solo vale un certificado firmado por **su** CA, que el Worker ya tiene guardada. Que dos clústeres usen el mismo nombre no es un problema.
- El certificado de cada Worker (`CN = node_id`, solo autenticación de cliente) dura 1 año y se renueva solo: cuando le quedan 4 meses, el Worker pide otro, con una clave nueva, por la conexión que ya tiene, lo usa una vez y entonces sustituye al anterior. Los trabajos siguen. Un Worker revocado no puede renovar.

## 2. Anuncio y búsqueda por mDNS

**Master:**
- Anuncia `_fusion._tcp.local.` en todas las interfaces activas menos loopback. El SRV apunta a `<instancia>.local.`, no al nombre del equipo, para que dos equipos con el mismo nombre no mezclen direcciones.
- Escucha por defecto en `[::]` (IPv4 e IPv6 a la vez): con un cable directo sin DHCP solo hay direcciones `fe80::`. Si se le obliga a `0.0.0.0`, no anuncia IPv6.
- Nombre de instancia: `<equipo>-<4 primeros hex de la huella de la CA>`.
- SRV: puerto de nodos (50052).
- TXT: `v=1`, `ca=<16 primeros hex de la huella de la CA>`, `pair=<puerto del emparejamiento por código>` y `approve=<puerto TLS de emparejamiento>`. Solo anuncia los puertos que de verdad están abiertos.
- Opciones: `--no-mdns`, y `--mdns-interface <nombre>` (repetible) para limitarlo, por ejemplo para dejar fuera `docker0`.

**Worker:**
- Busca durante unos 3 s (hasta 9 si no contesta ninguno) y agrupa las direcciones por instancia, CA y puerto (dos anuncios con el mismo nombre y distinta CA no se mezclan).
- Recuerda las direcciones que funcionaron. Prueba cada dirección como mucho 4 s, y como mucho 8 direcciones por anuncio, para que un anuncio falso no bloquee la reconexión.
- Orden: Ethernet antes que Wi-Fi; dentro de cada interfaz, IPv4, luego IPv6 global y por último IPv6 de enlace local.
- `fusion worker discover` lista los Masters visibles.

**Cable directo sin DHCP:** Linux da una dirección `fe80::/64` a toda interfaz Ethernet activa aunque no haya router, así que mDNS y la conexión funcionan sin configurar IPs. Escrita a mano, una dirección `fe80::` necesita su interfaz (`fusion worker join fe80::1%enp0s25`).

## 3. Emparejamiento por código (SPAKE2)

Un código de 6 dígitos no puede usarse como clave directa: quien observe un intercambio lo sacaría por fuerza bruta en milisegundos. Por eso se usa **SPAKE2** (crate `spake2` de RustCrypto, el mismo esquema que Magic Wormhole). Cada conexión deja al atacante probar **un solo** código, y no puede probar más sin conexión.

**`fusion master pair [--ttl 10m] [--require-approval]`:**
- Crea un código de 6 dígitos con un generador aleatorio seguro y lo guarda con su caducidad (10 min por defecto), 3 intentos y un solo uso.
- Solo hay **un código activo**: generar otro anula el anterior.
- Espera y enseña el resultado ("thinkpad-t410 se ha unido" o "código caducado").

**Protocolo** (servicio `CodePairingService`, puerto 50054, sin TLS: toda la seguridad la da SPAKE2):

1. Worker → Master: nombre y su mensaje SPAKE2.
2. Master: comprueba que hay un código vigente con intentos libres, **descuenta un intento antes de responder**, y envía su mensaje SPAKE2, la CA y un MAC de la CA.
3. Worker: si el MAC no cuadra, "código incorrecto o Master no auténtico" y aborta. Si cuadra, la CA queda autenticada sin comparar huellas. Envía su petición de certificado (CSR) con su MAC.
4. Master: verifica el MAC y la CSR, marca el código como **usado**, firma el certificado y lo devuelve. Con `--require-approval`, queda pendiente hasta `fusion master approve`.

**Límites:**
- 3 sesiones por código; al agotarlas, el código se anula.
- Una sesión de emparejamiento por segundo en todo el Master, y 10 s como mucho por sesión.
- Un atacante tiene 3 posibilidades entre 1.000.000 antes de quemar el código, y luego necesita que el operador genere otro.

**Flujo antiguo:** sigue disponible `fusion worker join <ip> --fingerprint <huella>` con `fusion master pending|approve|reject`. Las peticiones están limitadas a 1 por segundo y 32 pendientes.

## 4. Reconexión

- `fusion worker join` sin argumentos:
  - **Con identidad guardada:** usa la CA guardada. Busca por mDNS la instancia cuyo `ca=` coincide, con la última dirección buena como respaldo. El TLS con la CA guardada descarta los anuncios falsos.
  - **Sin identidad:** busca Masters. Si hay uno, pide el código; si hay varios, los lista para elegir con `--master <instancia>`.
- En cada reintento vuelve a buscar al Master, así que sigue funcionando si cambia de IP o de interfaz. Prueba primero la dirección que se le dio y las últimas 5 donde lo encontró, y después mDNS; así, un portátil que pierde el cable sigue por el Wi-Fi si alguna vez llegó al Master por él.
- `fusion worker install` deja el Worker como servicio de usuario que arranca solo.

## 5. Revocación

- `fusion master revoke <nodo>`: el nodo queda rechazado en toda conexión, se cierra su canal de trabajos y se cancelan sus trabajos sin terminar.
- `fusion master forget <nodo>`: borra los datos de un nodo ya revocado, salvo los trozos de lotes que hizo; su identidad sigue bloqueada.

## 6. Órdenes

| Orden | Qué hace |
| --- | --- |
| `fusion master start` | `--advertise-host` opcional; `--no-mdns`, `--mdns-interface`, `--pairing-code-bind` |
| `fusion master pair` | Genera un código y espera |
| `fusion master revoke <nodo>` / `forget <nodo>` | Expulsa un nodo / borra sus datos |
| `fusion worker join` | Sin argumentos: busca, pide el código o reconecta. `--code` para uso sin preguntas; `--master <ip\|instancia>` para elegir |
| `fusion worker discover` | Lista los Masters visibles |

## 7. Riesgos y límites

| Riesgo | Qué pasa | Qué hacer |
| --- | --- | --- |
| Un cortafuegos bloquea UDP 5353 (mDNS) o los puertos 50052/50054 | No hay descubrimiento | `--master <ip>`; el Worker también prueba la última dirección buena. `fusion worker discover` y `fusion doctor` lo diagnostican |
| Avahi ya escucha en el 5353 | — | `mdns-sd` usa `SO_REUSEPORT` y convive con Avahi |
| NetworkManager apaga el cable si falla el DHCP | No hay `fe80::` con cable directo | Comprobar con `ip -6 addr`; si pasa, poner `ipv6.method link-local` en esa conexión |
| Varias interfaces (Ethernet + Wi-Fi, docker, VPN) | Puede usar la interfaz equivocada | Orden de preferencia y `--mdns-interface` |
| Anuncios mDNS falsos | Un Worker intenta conectar a un impostor | El TLS con la CA guardada lo rechaza; al emparejar, el impostor solo consigue un intento |
| El código se guarda en claro en la base del Master | Quien lea la base puede emparejar mientras el código dure | La base está en la carpeta privada del Master, que ya guarda la clave de la CA. Vida corta y un solo uso |
| Un Worker pasa apagado (o sin su Master, o con un Master anterior a la renovación) los 4 últimos meses de su certificado | Caduca: el Master lo rechaza y el Worker lo dice | Emparejarlo otra vez como Worker nuevo |
