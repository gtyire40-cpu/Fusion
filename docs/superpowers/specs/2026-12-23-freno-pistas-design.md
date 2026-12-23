# Freno de pistas del cálculo anticipado (diseño)

**Estado:** hecho y probado en el ASUS (laboratorio, orientativo), 23-12-2026. Diseño propio, escrito durante el trabajo autónomo que pidió el usuario («si necesitas un diseño hazlo tú, razonado el cómo, porqué, cuánto y resultado»). Pieza del [cálculo anticipado](../../computo-predictivo.md) (fase 1c, experimentos E4 y E5). No cambia la clave, la confirmación ni la caché.

## 1. Por qué

T3 (peticiones al azar) en el ASUS, 22-12-2026, orientativo: con pistas, la espera bajó un 24,5 %, pero la **energía adicional fue del +11,4 %** (E4 permite un 5 %) y **el 48 % de la CPU especulativa** se gastó en claves que nunca se pidieron (E5 permite un 40 %). El cliente siguió mandando pistas («el siguiente archivo») aunque casi nunca acertaban: nada en Fusion mira si las pistas de un tipo sirven.

## 2. Objetivo, lo que no es y lo que sería un fracaso

- **Objetivo:** si las pistas de un tipo de trabajo se usan menos del **60 %** de las veces dentro de su plazo (`--useful-for`), el Master **deja de ejecutarlas** para ese tipo, y vuelve a hacerlo solo cuando vuelven a acertar.
- **No es:** un predictor. El cliente sigue mandando las pistas; el Master solo decide si las ejecuta. No cambia nada de los trabajos reales.
- **Fracaso aunque funcione:** frenar las pistas de una secuencia regular (T1, T2) y perder su ahorro, o que un trabajo real espere por el freno.

## 3. Cómo

**Qué es un acierto.** Una pista acierta si, dentro de su plazo (desde que se manda hasta su `--useful-for`), llega una **petición real** con la misma receta: mismo tipo, mismos argumentos, mismos archivos de entrada, mismo límite de CPU y misma versión pedida. Se compara por las columnas que ya guarda cada trabajo, sin calcular la clave (la clave depende del Worker; la receta no). Un uso después del plazo es suerte de la caché, no una predicción, y no cuenta.

**Cuándo se frena.** Al ir a colocar una pista, el Master mira las **últimas 40 pistas puntuadas** de ese tipo (puntuada = ya acertó, o ya pasó su plazo sin acertar). Si hay al menos 20 y aciertan menos del 60 %, la pista no se ejecuta: se cancela con el motivo («las pistas de este tipo se usaron 7 de 40 veces últimamente, menos del 60 %…»).

**Cómo se suelta.** Las pistas canceladas por el freno **se siguen puntuando** igual (siguen en la base con su plazo): si las peticiones reales vuelven a coincidir con ellas, la tasa sube y el freno se suelta solo. Así no hace falta gastar CPU en pruebas.

**Por qué el 60 %:** E5 pide que la energía desperdiciada no pase del 40 % de la especulativa; si las pistas aciertan el 60 % o más, eso se cumple de media. **Por qué 40 y 20:** T2 acierta alrededor del 70 %; con 40 pistas, la probabilidad de bajar por azar del 60 % es de un 6 %, y con 20 de un 11 % (binomial; con el 78 % que dio T2 en el ASUS, un 0,3 % con 40). Con menos de 20 puntuadas no se frena: no hay datos.

**Datos nuevos:** una columna `hint_until_ms` en `jobs`: el plazo original de una pista (no cambia cuando una petición real la toma), 0 en las copias de confirmación que crea el Master (no son pistas ni peticiones) y vacía en una petición real. Hoy `useful_until_ms` se borra cuando una petición toma la pista y la prioridad sube, así que ya no se sabría que fue una pista.

## 4. Formas de hacerlo

| Opción | Ventaja | Inconveniente |
| --- | --- | --- |
| **A. Tasa de aciertos por tipo, con pistas «en sombra» (la elegida)** | No gasta CPU para saber si vuelven a acertar; pocas líneas | Mira el tipo entero, no a cada cliente |
| B. Freno con pruebas: 1 de cada N pistas se ejecuta igual | Mide la tasa real | Las pruebas siguen desperdiciando la misma proporción de su CPU (E5 sigue fallando en proporción) |
| C. Presupuesto de energía por tipo | Ataca E4 directamente | Necesita RAPL en cada Worker (el T410 no tiene) y no distingue pistas buenas de malas |

## 5. Cuánto

Unas 70 líneas de Rust en `jobs.rs` (columna, función del freno y una comprobación al colocar una pista) y pruebas. Ningún cambio de protocolo.

## 6. Pruebas

- **Automáticas:** con 20 pistas puntuadas y menos del 60 % de aciertos, la siguiente pista se cancela con el motivo; con el 60 % o más, se coloca; con menos de 20, se coloca; una pista cancelada por el freno que luego coincide con una petición real cuenta como acierto y suelta el freno; una copia de confirmación no cuenta como petición.
- **En hardware (ASUS, laboratorio, orientativo como T3 del 22-12-2026):** repetir T3 con pistas (B3) y T1 con pistas, mismo guion (`target/rm/pc1c/exp.py`), y comparar con las cifras anteriores: en T3, energía adicional y CPU desperdiciada; en T1, que el freno no salte y los aciertos sigan igual.

## 7. Resultado medido (23-12-2026, ASUS, laboratorio, orientativo)

Hecho como se describe (opción A): columna `hint_until_ms`, `hint_brake` y la comprobación al colocar una pista, en `jobs.rs`. Prueba automática `hints_rarely_used_in_time_stop_running_until_requests_match_them_again`; 415 pruebas del workspace en verde. En el equipo: Master y Worker de laboratorio en el ASUS (los mismos que T3 del 22-12-2026, solo ese Worker), guion `target/rm/pc1c/exp.py e3`, 200 peticiones, 4 s entre ellas, pistas con `--useful-for 60s`. Salidas: `target/rm/pc1c/e3-brake.out` y `e3-brakeL.out`.

| Secuencia | Espera media | Reutilizados | CPU especulativa (pistas y confirmaciones) | De ella, en claves nunca pedidas |
| --- | --- | --- | --- | --- |
| T3 sin pistas (B1) | 0,318 s | 19 | 0 | — |
| T3 con pistas, **sin freno** (22-12-2026) | 0,233 s | 86 | 37 CPU-s, 212 ejecuciones | 48 % |
| T3 con pistas, **con freno** | 0,293 s (−7,9 % frente a B1) | 46 | **9,9 CPU-s**, 57 ejecuciones | **31 %** |
| T1 con pistas, con freno | 0,150 s | 175 | 61,2 CPU-s, 352 ejecuciones | 1 % |

- **T3:** de 200 pistas, 117 no se ejecutaron (frenadas), 54 se sirvieron de resultados que ya existían (sin CPU) y 29 se ejecutaron (más sus 28 confirmaciones). Las 34 primeras corrieron todas: una pista solo se puntúa cuando acierta o cuando pasan sus 60 s, así que el freno necesita unas 34 pistas para tener 20 puntuadas. Aciertos a tiempo: 4 de las 83 no frenadas y 7 de las 117 frenadas (un 6 % en total): en T3 las pistas casi nunca aciertan dentro de su plazo; el ahorro de espera sin freno venía de la caché (resultados pedidos al azar más tarde), no de las predicciones.
- **E5 (CPU desperdiciada ≤ 40 %):** pasa del 48 % al 31 %. La CPU especulativa baja un 73 %.
- **E4 (espera no peor que B1 en más de un 1 %):** sigue cumpliéndose (−7,9 %), aunque se pierde la mayor parte del ahorro de T3 sin freno (−24,5 %).
- **Energía (segunda tanda, midiendo el ASUS):** en la primera tanda el guion leyó por error el contador del X280 (en reposo y con batería, 0,55 W), así que T3 se repitió con `E3RAPL=local`. Paquete del ASUS: T3 sin pistas **6756 J** en 865 s (7,81 W); T3 con pistas y freno **6978 J** en 865 s (8,07 W): **+3,3 %**, dentro del 5 % de E4 (sin freno, el 22-12-2026: +11,4 %). En esa tanda: espera media 0,323 s sin pistas y 0,300 s con ellas (−7,1 %), 124 pistas frenadas, 51 ejecuciones especulativas con 8,8 CPU-s, el **36 %** en claves nunca pedidas.
- **Con esto, en T3 (orientativo, un solo equipo que además es el Master):** E4 se cumple en espera y en energía, y E5 en CPU desperdiciada. Falta repetirlo con el X280 enchufado, como pide el plan.
- **T1, justo después de T3:** el freno venía puesto por T3 y frenó las 24 primeras pistas; como esas pistas frenadas acertaban (24 de 24), se soltó solo en la pista 25, sin gastar CPU en pruebas. Desde ahí, 175 de 176 pistas acertaron y el 1 % de la CPU especulativa fue a claves no pedidas.
