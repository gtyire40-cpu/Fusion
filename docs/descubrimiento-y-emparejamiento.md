# Descubrimiento y emparejamiento sin configuración

*English: [en/discovery-and-pairing.md](en/discovery-and-pairing.md)*

Estado: **criterio de finalización cumplido en los equipos el 01-12-2026**, con una prueba pendiente en los equipos (Fase 3.5, adelanto de la Fase 6). Implementado: todas las secciones (3.1 identidad estable, 3.2 mDNS, 3.3 código con SPAKE2, 3.4 reconexión, 3.5 revocación y además `master forget`). También D1: el Worker y el Master negocian la versión del protocolo al registrarse (ver `crates/fusion-network/src/protocol.rs`). mDNS validado en los equipos el 01-12-2026 y D1 con un binario anterior el 07-12-2026; falta en los equipos la conexión solo por `fe80::`. Diferencias con el diseño: el intercambio SPAKE2 son dos llamadas gRPC (`StartCodePairing` y `FinishCodePairing`) y el Master guarda la sesión en memoria durante 10 s como máximo; un Worker emparejado solo busca por mDNS cuando no responde ninguna dirección conocida (las recordadas se prueban antes, porque es más rápido).

## 1. Situación de partida (antes de la Fase 3.5)

Revisión de la implementación tras la Fase 3a, antes de esta fase (se conserva como referencia).

### Certificados (`fusion-network`)

| Elemento | Hoy | Problema |
| --- | --- | --- |
| CA del Master | Autofirmada, 10 años, `ca.pem` + `ca-key.pem` en el directorio de datos. | Ninguno. Se mantiene. |
| Certificado TLS del Master | Se regenera en cada arranque. Su única SAN es `--advertise-host`, que por defecto es `127.0.0.1`. | Si se olvida la opción o cambia la IP (DHCP, cambio de cable a Wi-Fi), los Workers no pueden verificar al Master. |
| Certificado del Worker | `CN = node_id`, solo `clientAuth`, 1 año. Firmado al aprobar la CSR. | Ninguno para esta fase. No hay renovación ni revocación. |
| Validación en el Worker | `domain_name(<IP del Master>)` y CA guardada en `worker-<id>/ca.pem`. | Depende de la IP. |

### Emparejamiento

1. El Worker descarga la CA por HTTP en claro (puerto 50053).
2. El usuario la verifica comparando la huella SHA-256 de 64 caracteres.
3. El Worker envía su CSR por TLS sin autenticar al cliente (puerto 50051, `PairingService`) y consulta el estado cada 2 s.
4. En otra terminal del Master: `fusion master pending` y `fusion master approve <UUID>`.

Problemas:
- `worker join` **siempre** exige la IP y `--fingerprint`, incluso con una identidad ya guardada, y vuelve a descargar la CA.
- `RequestPairing` no tiene límite de peticiones: cualquiera en la red puede llenar la tabla de pendientes.
- No existe `revoke`. Al facilitar el emparejamiento, hace falta poder expulsar un nodo.

### CLI

`master start --advertise-host`, `master pending|approve|reject`, `worker join <ip> --fingerprint ... [--recover-node-id]`, `nodes list|show`, `job ...`.

## 2. Objetivo

```
ASUS:  fusion master start
ASUS:  fusion master pair            → "Código: 482-913 (válido 10 min, un solo uso)"
T410:  fusion worker join            → encuentra el Master, pide el código, queda emparejado
T410 (siguientes veces): fusion worker join  → se conecta solo, aunque cambie la IP
```

Requisitos:
- mDNS en todas las interfaces compatibles.
- Ethernet directo sin DHCP mediante IPv6 de enlace local.
- Identidad del Master independiente de la IP.
- Código corto de un solo uso, con caducidad y límite de intentos.
- Reconexión automática de Workers ya autorizados.
- **Descubrir no autoriza nunca.**

## 3. Cambios propuestos

### 3.1 Identidad estable del Master

- El certificado TLS del Master lleva siempre la SAN DNS fija **`fusion-master`**. Además añade `--advertise-host` (si se indica) y todas las IPs locales que no sean de loopback, para que los Workers antiguos, que validan por IP, sigan funcionando.
- Los Workers nuevos conectan con `domain_name("fusion-master")`. La seguridad no depende del nombre: solo es válido un certificado firmado por **su** CA, que el Worker ya tiene guardada. Que dos clústeres usen el mismo nombre no es un problema.
- `--advertise-host` pasa a ser opcional.

### 3.2 Anuncio y descubrimiento mDNS (crate `mdns-sd`)

**Master:**
- Anuncia `_fusion._tcp.local.` en todas las interfaces activas excepto loopback. El SRV apunta a `<instancia>.local.`, no al nombre del equipo, para que dos equipos con el mismo nombre (p. ej. `pop-os`) no mezclen direcciones.
- Escucha por defecto en `[::]` (IPv4 e IPv6 a la vez): con un cable directo sin DHCP solo hay direcciones `fe80::`. Si se le obliga a `0.0.0.0`, no anuncia direcciones IPv6.
- Nombre de instancia: `<hostname>-<4 primeros hex de la huella de la CA>`.
- SRV: puerto de nodos (50052).
- TXT: `v=1`, `ca=<16 primeros hex de la huella de la CA>`, `pair=<puerto de emparejamiento por código>` y `approve=<puerto TLS de emparejamiento>` (para esperar la aprobación con `--require-approval`). Se anuncian los puertos realmente abiertos y, si el servicio de nodos escucha en una sola IP, solo esa dirección.
- Opciones: `--no-mdns`, y `--mdns-interface <nombre>` (repetible) para limitarlo, por ejemplo para excluir `docker0`.

**Worker:**
- Busca durante unos 3 s y agrupa las direcciones por instancia, CA y puerto (dos anuncios con el mismo nombre y distinta CA no se mezclan). `mdns-sd` devuelve las IPv6 con su `scope_id`.
- Un Worker emparejado recuerda las direcciones y el puerto que funcionaron; prueba cada dirección con un tiempo máximo de 4 s y como mucho 8 direcciones por anuncio, para que un anuncio falso no bloquee la reconexión.
- Prueba las direcciones por orden:
  1. Ethernet antes que Wi-Fi, usando la clasificación de interfaces que ya tiene `fusion-discovery`.
  2. Dentro de cada interfaz: IPv4, IPv6 global y por último IPv6 de enlace local.
- La conexión usa un conector TCP propio (`Endpoint::connect_with_connector`) que abre un `SocketAddrV6` con su `scope_id`. La URI de hyper no admite zonas (`%enp3s0`), pero tonic aplica TLS igualmente sobre ese conector.
- Comando de diagnóstico: `fusion worker discover` lista los Masters visibles.

**Ethernet directo sin DHCP:** Linux asigna una dirección `fe80::/64` a toda interfaz Ethernet activa aunque no haya router, así que mDNS sobre IPv6 y la conexión funcionan sin configurar IPs. Escrita a mano, una dirección `fe80::` necesita su interfaz (`fusion worker join fe80::1%enp0s25`); sin ella se rechaza con un mensaje que lo explica.

### 3.3 Emparejamiento por código (SPAKE2)

Un código de 6 dígitos no puede usarse como clave directa (por ejemplo con HMAC): quien observe un intercambio lo descifraría por fuerza bruta en milisegundos. Por eso se usa un **PAKE** (SPAKE2, crate `spake2` de RustCrypto, el mismo esquema que usa Magic Wormhole). Cada conexión permite al atacante probar **un solo** código, y no puede probar más sin conexión.

**Generación (`fusion master pair [--ttl 10m] [--require-approval]`):**
- Crea un código de 6 dígitos con un generador aleatorio seguro (CSPRNG) y lo guarda en la tabla `pairing_codes` con: caducidad (10 min por defecto), máximo 3 intentos, un solo uso y estado.
- Solo hay **un código activo** a la vez: generar otro invalida el anterior.
- El comando espera mostrando el resultado: "thinkpad-t410 se ha unido" o "código caducado".

**Protocolo** (servicio gRPC `CodePairingService` en texto plano, puerto 50054; toda la seguridad la da el PAKE):

1. Worker → Master: `nombre`, `msg_spake_W`.
2. Master:
   - Comprueba que hay un código activo, no caducado y con intentos libres.
   - **Descuenta un intento antes de responder.** Cada sesión es una adivinanza, la termine el atacante o no.
   - Responde: `msg_spake_M`, `ca_pem` y `MAC_K("master" ‖ transcript ‖ ca_pem)`.
3. Worker:
   - Si el MAC no cuadra: "código incorrecto o Master no auténtico" y aborta. Un Master falso solo consigue una adivinanza.
   - Si cuadra, la CA queda autenticada **sin la huella larga**. Envía `csr_pem` y `MAC_K("worker" ‖ transcript ‖ csr_pem)`.
4. Master:
   - Verifica el MAC y la CSR, marca el código como **usado** y firma el certificado.
   - Lo registra en `pairing_requests` (estado 2, igual que `approve`).
   - Devuelve `certificate_pem` y un MAC.
   - Con `--require-approval`, queda pendiente hasta `fusion master approve`, como hoy.

**Límites:**
- 3 sesiones por código; al agotarlas, el código se invalida.
- Como máximo una sesión de emparejamiento por segundo en todo el Master.
- Timeout de 10 s por sesión.
- La probabilidad de que un atacante acierte antes de quemar el código es de 3 entre 1.000.000, y después tiene que pedir otro código al operador.

**Autorización:** la da el código, que el operador genera a propósito. Descubrir un Master por mDNS no concede nada.

### 3.4 Reconexión automática

- `fusion worker join` sin argumentos:
  - **Con identidad guardada:** usa la CA guardada, sin descarga ni huella. Busca por mDNS la instancia cuyo `ca=` coincide, con la última dirección buena como respaldo, y se conecta. El TLS con la CA guardada descarta los anuncios falsos.
  - **Sin identidad:** busca Masters. Si hay uno, pide el código; si hay varios, los lista para elegir con `--master <instancia>`.
- `worker-identity.json` gana el campo opcional `last_master_addresses` (`#[serde(default)]`), compatible en ambos sentidos.
- El bucle de reconexión de la 3a vuelve a descubrir al Master en cada reintento, así que sigue funcionando si cambia de IP o de interfaz.
- Siguiente paso, en la Fase 6: un servicio systemd de usuario.

### 3.5 Revocación básica

- `fusion master revoke <nodo>` añade el nodo a una tabla nueva, `revoked_nodes`. No se puede usar un estado nuevo en `pairing_requests` porque su `CHECK (state IN (1,2,3))` no se puede modificar en SQLite.
- `register`, `heartbeat`, `update_resources` y `job_channel` rechazan los nodos revocados.
- Si el Worker revocado está conectado, se cierra su canal de trabajos.

### 3.6 CLI resultante

| Comando | Cambio |
| --- | --- |
| `fusion master start` | `--advertise-host` opcional; `--no-mdns`, `--mdns-interface`, `--pairing-code-bind`. |
| `fusion master pair` | **Nuevo**: genera un código y espera. |
| `fusion master revoke <nodo>` | **Nuevo.** |
| `fusion worker join` | Sin argumentos: descubre, pide el código o reconecta. `--code` para uso no interactivo. `--master <ip\|instancia>` para forzar. Se mantiene `<ip> --fingerprint` (flujo antiguo). |
| `fusion worker discover` | **Nuevo**: diagnóstico. |

## 4. Compatibilidad con nodos ya emparejados

- **No cambia nada de lo guardado:** la CA, los certificados de Worker, `worker-identity.json`, `worker-<id>/` y las tablas `pairing_requests` y `nodes` siguen igual. Solo se **añaden** tablas (`pairing_codes`, `revoked_nodes`) y un campo opcional en el JSON.
- **Worker nuevo con identidad antigua:** reutiliza la CA guardada y se conecta sin volver a emparejarse.
- **Worker antiguo con Master nuevo:** siguen activos `PairingService` (50051) y la descarga de la CA (50053), y el certificado del Master incluye las IPs locales. El flujo con `--fingerprint` funciona igual.
- **Worker nuevo con Master antiguo:** no hay anuncio mDNS, así que se usa `--master <ip>` y, para emparejar, el flujo antiguo con huella.
- **Pruebas:** se mantienen `phase1_pairing.rs` y `phase3_jobs.rs` y se añade una prueba de un nodo emparejado con el flujo antiguo que reconecta con el binario nuevo.

## 5. Riesgos

| Riesgo | Impacto | Mitigación |
| --- | --- | --- |
| Cortafuegos que bloquea UDP 5353 (mDNS) o los puertos 50052/50054. | No hay descubrimiento. | Respaldo con `--master <ip>` y la última dirección conocida. `fusion worker discover` lo diagnostica. Documentar ufw y firewalld. |
| Avahi ya escucha en el 5353. | Conflicto de socket. | `mdns-sd` usa `SO_REUSEPORT` y convive con Avahi. Validar en Pop!_OS y Fedora. |
| NetworkManager desactiva la conexión por cable si falla el DHCP. | Sin `fe80::` con cable directo. | Comprobarlo en los dos equipos (`ip -6 addr`). Si pasa, documentar `ipv6.method link-local` o `ipv4.method link-local`. |
| Varias interfaces (Ethernet + Wi-Fi, docker, VPN). | Conexión por la interfaz lenta o equivocada. | Orden de preferencia y `--mdns-interface`. |
| Anuncios mDNS falsos. | Un Worker intenta conectar a un impostor. | El TLS con CA guardada lo rechaza; al emparejar, el impostor solo consigue una adivinanza del código. |
| Fuerza bruta del código. | Emparejamiento no autorizado. | SPAKE2, 3 intentos por código, caducidad, un solo uso, 1 sesión/s. |
| Madurez del crate `spake2`. | Error criptográfico. | Usar la versión estable 0.4 (no la 0.5-pre), fijada en `Cargo.lock`. Pruebas de vectores e interoperabilidad. Sin criptografía propia. |
| Código guardado en claro en SQLite. | Quien lea la base puede emparejar mientras el código esté vigente. | La base está en el directorio privado del Master, que ya contiene la clave de la CA (riesgo mayor). Vida corta y un solo uso. |
| Inundación de `RequestPairing` (flujo antiguo). | Tabla de pendientes llena. | Implementado: 1 petición por segundo y 32 pendientes como máximo. |
| El entorno de desarrollo (VS Code en Flatpak) no permite multicast. | No se puede probar mDNS aquí. | Pruebas unitarias del orden y el filtrado de direcciones; integración con `--no-mdns --master 127.0.0.1`; validación real en el ASUS y el T410. |
| Certificados de Worker de 1 año sin renovación. | Los nodos dejarán de conectar dentro de un año. | Fuera de esta fase, pero queda anotado en el ROADMAP. |
