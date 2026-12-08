# Contribuir a Fusion

*English: [CONTRIBUTING.en.md](CONTRIBUTING.en.md)*

Gracias por ayudar a construir Fusion. Este repositorio está organizado como un
workspace de Cargo y sigue las fases descritas en [ROADMAP.md](ROADMAP.md).

## Antes de empezar

- Lee [README.md](README.md) y [ROADMAP.md](ROADMAP.md). Los diseños detallados
  están en [docs/](docs/).
- Trabaja en la fase indicada. Una fase no se cierra hasta cumplir su criterio
  de finalización **en equipos reales**.
- Describe el problema y el enfoque antes de hacer cambios grandes.
- No introduzcas dependencias de nube ni servicios externos.

## Principios que no se negocian

- **Seguridad.** No debilites la validación TLS, no aceptes cualquier
  certificado y no elimines la autenticación mutua. Lee
  [SECURITY.md](SECURITY.md).
- **Compatibilidad con nodos ya emparejados.** Un Worker emparejado con una
  versión anterior debe seguir funcionando sin volver a emparejarse.
- **Cualquier distribución Linux.** Nada de código específico de una
  distribución. Usa interfaces del núcleo y detecta lo que falte, explicándolo
  con un mensaje claro. No fijes rutas como `/usr/bin/…` en el código ni en los
  tests si no existen en todas las distribuciones (`/bin/sh` y `/bin/true` sí
  existen).
- **No suponer nada del hardware.** Mide en lugar de suponer: las velocidades,
  núcleos o memoria se leen o se aprenden, nunca se fijan en tablas.
- **No ocultar límites.** Si el sistema no puede imponer algo (límites,
  sandbox), Fusion lo dice y rechaza lo que dependa de ello. Nunca acepta en
  silencio una garantía que no puede cumplir.
- **Sin `unsafe`.** El workspace lo prohíbe (`unsafe_code = "deny"`).

## Desarrollo local

Fusion requiere Rust 1.85 o superior y un compilador de C (para dependencias
como SQLite y zstd).

```bash
cargo fmt --all
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Tests

- **Unitarios:** en cada crate, con datos simulados cuando dependen del sistema.
- **De extremo a extremo:** en `crates/fusion-cli/tests/`, con procesos reales
  de Master y Worker. Usan `--no-mdns` y puertos libres para no depender de la
  red.
- **Tests que necesitan algo del sistema:**
  - Los que requieren cgroups o multicast reales están marcados `#[ignore]` y
    se ejecutan desde una terminal normal (no en sandboxes como Flatpak):
    ```bash
    cargo test -p fusion-cli --test phase3b_limits -- --ignored --nocapture
    cargo test -p fusion-cli --test phase35_mdns -- --ignored --nocapture
    ```
  - Los que necesitan `gcc`, `make`, una dirección `fe80::` o bubblewrap se
    saltan solos, con un mensaje, si no están. El sandbox de compilación
    (`phase4_remote` y los tests de `fusion-build`) solo se prueba de verdad
    donde bubblewrap puede crear sandboxes; en el resto se comprueba que el
    mensaje de error explica por qué.
- **Varias distribuciones:** `ci/distro-test.sh` compila y ejecuta los tests
  dentro de un contenedor. GitHub Actions lo hace en Debian, Ubuntu, Fedora,
  Arch, openSUSE y Alpine. Para probar una a mano:
  ```bash
  docker run --rm --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
      -e FUSION_REQUIRE_SANDBOX=1 -v "$PWD":/src:ro fedora:latest sh /src/ci/distro-test.sh
  ```
  Las dos opciones `--security-opt` permiten a bubblewrap crear su sandbox
  dentro del contenedor, y `FUSION_REQUIRE_SANDBOX=1` hace que los tests del
  sandbox fallen en vez de saltarse si no puede.
  Ejecuta las distribuciones de una en una: con varias a la vez en la misma
  máquina, los tests con tiempos límite pueden fallar por falta de CPU.
- **Un test debe fallar si el fallo que cubre vuelve.** Para comprobarlo,
  introduce el fallo a propósito, mira que el test falla y deshazlo.
  **Vuelve a compilar después**, antes de medir o de dar nada por bueno.

## Protocolo

- Los cambios en `crates/fusion-proto/proto/fusion.proto` solo **añaden**
  campos, con números nuevos; nunca reutilizan ni cambian los existentes.
- Si un cambio necesita que los dos lados lo entiendan, sube
  `MAX_PROTOCOL` en `crates/fusion-network/src/protocol.rs`, anota la versión
  en su historial y no envíes la novedad a nodos que negociaron una versión
  anterior.
- Añade un test de que los mensajes de la versión anterior se siguen
  entendiendo.

## Cambios

- Mantén cada cambio pequeño y enfocado.
- Añade pruebas para comportamiento nuevo o errores corregidos.
- Ejecuta format, build, tests y clippy antes de abrir una solicitud de cambios.
- Documenta los cambios visibles en `README.md`, `ROADMAP.md` o en el documento
  de diseño correspondiente.
- La documentación va en español, con su versión en inglés (`README.en.md`,
  `CONTRIBUTING.en.md`, `SECURITY.en.md` y `docs/en/`): si cambias una, cambia
  la otra. El código y sus comentarios, en inglés.
- Los mensajes que ve el usuario se escriben en los dos idiomas con
  `fusion_i18n::t!("English", "Español")`. Los textos que se guardan en la base
  de datos o viajan a otro equipo van en inglés (un equipo no sabe el idioma
  del otro). Los tests leen los mensajes en inglés (`.cargo/config.toml` fija
  `FUSION_LANG=en`). La ayuda de una opción u orden nueva se traduce en
  `crates/fusion-cli/src/help_es.rs` (un test falla si falta). No compares un
  error por su texto: en español es otro.

## Pruebas con hardware

- Cuando una prueba dependa de hardware o de la distribución, separa la
  detección de los datos simulados. Las pruebas no deben fallar porque un
  equipo no tenga GPU, sensores térmicos o interfaces concretas.
- En `ROADMAP.md` una tarea solo se marca como hecha con una prueba real; lo
  automatizado y lo validado en equipos se anotan por separado. Indica la fecha,
  el commit y los equipos usados.

## Commits y solicitudes de cambios

- Usa mensajes de commit claros en presente.
- Incluye el alcance, por ejemplo: `network: validar configuración mTLS`.
- Explica qué se probó y en qué equipos y distribuciones, si aplica.
