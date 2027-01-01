//! `--help` in Spanish: the help is written in English (doc comments) and,
//! when the language is Spanish, every text of the command tree is swapped
//! for its translation here. A test checks that none is missing.

use clap::Command;

/// The command tree with its help in Spanish.
pub fn translate(mut cmd: Command) -> Command {
    // Built first, so the help and version flags and the `help` subcommand
    // clap adds are there to translate too.
    cmd.build();
    walk(cmd)
}

fn walk(cmd: Command) -> Command {
    let about = cmd.get_about().map(ToString::to_string);
    let long_about = cmd.get_long_about().map(ToString::to_string);
    // A heading sorts its arguments by name: keep the order they were
    // defined in, as the English help shows them.
    let mut order = 0;
    let mut cmd = cmd
        .subcommand_help_heading("Comandos")
        .subcommand_value_name("COMANDO")
        .mut_args(|arg| {
            let help = arg.get_help().map(ToString::to_string);
            let long_help = arg.get_long_help().map(ToString::to_string);
            let heading = if arg.is_positional() {
                "Argumentos"
            } else {
                "Opciones"
            };
            order += 1;
            // clap adds "[default: …]" and "[possible values: …]" in
            // English: they go in here, in Spanish, and clap's are hidden.
            let mut extra = String::new();
            let defaults: Vec<String> = arg
                .get_default_values()
                .iter()
                .map(|value| value.to_string_lossy().into_owned())
                .collect();
            // Only where there is a help text to carry them.
            // As clap: not for a flag (its implicit "false").
            let hide_default = help.is_some()
                && arg.get_action().takes_values()
                && !defaults.is_empty()
                && !arg.is_hide_default_value_set();
            if hide_default {
                extra.push_str(&format!(" [por defecto: {}]", defaults.join(", ")));
            }
            let values: Vec<String> = arg
                .get_possible_values()
                .iter()
                .filter(|value| !value.is_hide_set())
                .map(|value| value.get_name().to_owned())
                .collect();
            let hide_values = help.is_some()
                && arg.get_action().takes_values()
                && !values.is_empty()
                && !arg.is_hide_possible_values_set();
            if hide_values {
                extra.push_str(&format!(" [valores posibles: {}]", values.join(", ")));
            }
            let mut arg = arg.help_heading(heading).display_order(order);
            if let Some(help) = help {
                arg = arg.help(tr(&help) + &extra);
            }
            if let Some(long_help) = long_help {
                arg = arg.long_help(tr(&long_help) + &extra);
            }
            if hide_default {
                arg = arg.hide_default_value(true);
            }
            if hide_values {
                arg = arg.hide_possible_values(true);
            }
            arg
        })
        .mut_subcommands(walk);
    // clap writes "[OPTIONS]" itself: the usage line goes in already translated.
    let usage = usage_es(&cmd.render_usage().to_string());
    cmd = cmd.help_template(format!(
        "{{about-with-newline}}\nUso: {usage}\n\n{{all-args}}{{after-help}}"
    ));
    if let Some(about) = about {
        cmd = cmd.about(tr(&about));
    }
    if let Some(long_about) = long_about {
        cmd = cmd.long_about(tr(&long_about));
    }
    cmd
}

/// clap's usage ("Usage: fusion x [OPTIONS]") without its title, in Spanish.
fn usage_es(usage: &str) -> String {
    let usage = usage.trim_end();
    usage
        .strip_prefix("Usage: ")
        .unwrap_or(usage)
        .replace("[OPTIONS]", "[OPCIONES]")
        // Further lines are aligned under "Usage: "; "Uso: " is 2 shorter.
        .replace("\n       ", "\n     ")
}

fn tr(en: &str) -> String {
    es(en).map_or_else(|| en.to_owned(), str::to_owned)
}

/// The Spanish of an English help text.
fn es(en: &str) -> Option<&'static str> {
    Some(match en {
        "Accept compilation units from the Master (Phase 4): they run with the Master's compiler, in a bubblewrap sandbox without network, inside the job limits" => {
            "Aceptar unidades de compilación del Master (Fase 4): se compilan con el compilador del Master, en un sandbox de bubblewrap sin red y dentro de los límites de los trabajos"
        }
        "Address of the code pairing service (`fusion master pair`)" => {
            "Dirección del servicio de emparejamiento con código (`fusion master pair`)"
        }
        "Serve the dashboard, a read-only web page with the state of the cluster, at this address of this machine (default 127.0.0.1:50055)" => {
            "Servir la dashboard, una página web de solo lectura con el estado del clúster, en esta dirección de este equipo (por defecto 127.0.0.1:50055)"
        }
        "Let the Master change this machine's budget for jobs (the marks of the dashboard), up to the machine's size. Without it, only `fusion worker budget` here changes it" => {
            "Dejar que el Master cambie el presupuesto de este equipo para trabajos (las marcas de la dashboard), hasta el tamaño del equipo. Sin esto, solo lo cambia `fusion worker budget` aquí"
        }
        "Where this Worker serves its own panel, a web page on this machine with its state, pause, budget, recent jobs and local cache. It is on by default at 127.0.0.1:50056; another address goes after `=` (--dashboard=127.0.0.1:8080)" => {
            "Dónde sirve este Worker su propio panel, una página web en este equipo con su estado, pausa, presupuesto, últimos trabajos y caché local. Está encendido por defecto en 127.0.0.1:50056; otra dirección va tras `=` (--dashboard=127.0.0.1:8080)"
        }
        "Do not serve this Worker's panel" => "No servir el panel de este Worker",
        "Allow running as root (not recommended: jobs would run as root)" => {
            "Permitir ejecutarlo como root (no recomendado: los trabajos correrían como root)"
        }
        "Also compile locally and compare both objects byte by byte" => {
            "Compilar también aquí y comparar los dos objetos byte a byte"
        }
        "Also the output of earlier attempts (by default, the last one)" => {
            "También la salida de los intentos anteriores (por defecto, solo la del último)"
        }
        "Announce only on this interface (repeatable), e.g. to skip docker0" => {
            "Anunciar solo en esta interfaz (se puede repetir), por ejemplo para saltarse docker0"
        }
        "Approve a worker's pairing request" => {
            "Aprobar la petición de emparejamiento de un Worker"
        }
        "Arguments for the job type" => "Argumentos para el tipo de trabajo",
        "CPU limit for the job in cores (e.g. 1.5), or auto: what the jobs of its type used, so several fit at once, or all: the Worker budget. Default: auto" => {
            "Límite de CPU del trabajo, en núcleos (por ejemplo 1.5), o auto: lo que usaron los trabajos de su tipo, para que quepan varios a la vez, o all: el presupuesto del Worker. Por defecto: auto"
        }
        "CPU weight of the Worker's systemd scope against the rest of the machine (1-10000; desktop programs have 100): with the CPU busy, the owner's programs get 100 parts for every one of these of the Worker" => {
            "Peso de CPU del scope de systemd del Worker frente al resto del equipo (1-10000; los programas del escritorio tienen 100): con la CPU ocupada, los programas del dueño reciben 100 partes por cada una de estas del Worker"
        }
        "Run jobs and compilation units only on these CPUs (e.g. 2-3 or 0,2,4), leaving the others to the owner. The budget then defaults to these CPUs. Default: any CPU" => {
            "Ejecutar los trabajos y las unidades de compilación solo en estas CPUs (por ejemplo 2-3 o 0,2,4) y dejar las demás al dueño. El presupuesto pasa a ser, por defecto, estas CPUs. Por defecto: cualquier CPU"
        }
        "Let jobs run while the owner's programs use the CPU. By default the Worker freezes its jobs while programs outside Fusion use the CPU and lets them go on a second after (beside a job, those programs ran up to twice as slow); time frozen does not count. Already the default when the Master runs on this machine: its owner sent the jobs" => {
            "Dejar correr los trabajos mientras los programas del dueño usan la CPU. Por defecto, el Worker congela sus trabajos mientras programas ajenos a Fusion usan la CPU y siguen un segundo después (junto a un trabajo, esos programas iban hasta el doble de lentos); el tiempo congelado no cuenta. Ya es así por defecto cuando el Master corre en este equipo: los trabajos los envió su dueño"
        }
        "Cancel a queued or running job" => "Cancelar un trabajo en cola o en marcha",
        "Change this machine's budget for jobs without restarting the Worker (over its --max-job-* options; it stays after a restart). Running jobs go on. Without options, shows what was set" => {
            "Cambiar el presupuesto de trabajos de este equipo sin reiniciar el Worker (por encima de sus opciones --max-job-*; se mantiene al reiniciar). Los trabajos en marcha siguen. Sin opciones, muestra lo que hay puesto"
        }
        "Compile ahead while editing: watches the files of the last build in this directory and compiles the units an edit touches, in the background, so the next build finds them in the cache" => {
            "Compilar por adelantado mientras editas: vigila los ficheros del último build de esta carpeta y compila en segundo plano las unidades que toca cada cambio, para que el siguiente build las encuentre en la caché"
        }
        "Compile on a Worker: fusion unit compile --node N -- gcc -O2 -c foo.c -o foo.o" => {
            "Compilar en un Worker: fusion unit compile --node N -- gcc -O2 -c foo.c -o foo.o"
        }
        "Compile one unit on a given Worker (run on the Master)" => {
            "Compilar una unidad en un Worker concreto (en el Master)"
        }
        "Compile only on this machine, even if a Master is running here" => {
            "Compilar solo en este equipo, aunque haya un Master en marcha aquí"
        }
        "Compile through Fusion: fusion cc <compiler> <arguments> (what `fusion build` uses; also a CMake compiler launcher: \"fusion;cc\")" => {
            "Compilar a través de Fusion: fusion cc <compilador> <argumentos> (lo que usa `fusion build`; también sirve como lanzador de compilador en CMake: \"fusion;cc\")"
        }
        "Compiler name or path" => "Nombre o ruta del compilador",
        "Compiler packages sent to Workers (run on the Master)" => {
            "Paquetes de compilador que se envían a los Workers (en el Master)"
        }
        "Data directory of the Master (or Worker) that distributes builds" => {
            "Carpeta de datos del Master (o del Worker) que reparte los builds"
        }
        "Data directory of the Master that distributes the build" => {
            "Carpeta de datos del Master que reparte el build"
        }
        "Delete a revoked Worker's records (node, pairing request, jobs and logs). Its identity stays blocked. Revoke it first" => {
            "Borrar los registros de un Worker revocado (nodo, petición de emparejamiento, trabajos y registros). Su identidad sigue bloqueada. Hay que revocarlo antes"
        }
        "Delete every cached compilation" => "Borrar todas las compilaciones de la caché",
        "Distributed computing for Linux" => "Computación distribuida para Linux",
        "Do not announce this Master on the local network (mDNS)" => {
            "No anunciar este Master en la red local (mDNS)"
        }
        "Do not look for the Master on the local network (mDNS)" => {
            "No buscar el Master en la red local (mDNS)"
        }
        "Do not restart the Worker inside its own systemd scope automatically" => {
            "No relanzar el Worker automáticamente dentro de su propio scope de systemd"
        }
        "Extra address or hostname for the TLS certificate. Optional: the certificate is always valid for the name \"fusion-master\" and for every local IP address" => {
            "Dirección o nombre extra para el certificado TLS. Opcional: el certificado siempre vale para el nombre \"fusion-master\" y para todas las IP locales"
        }
        "Failure causes that use --retries: disconnect (the Worker went away), error (it could not start), exit (non-zero exit or killed), timeout, oom (memory limit), rejected (the Worker refused it). Default: disconnect. A job type marked not idempotent on the Worker is never retried by itself (see `fusion job retry`)" => {
            "Causas de fallo que usan --retries: disconnect (el Worker se fue), error (no pudo arrancar), exit (salió con error o lo mataron), timeout, oom (límite de memoria), rejected (el Worker lo rechazó). Por defecto: disconnect. Un tipo de trabajo marcado como no repetible en el Worker nunca se reintenta solo (ver `fusion job retry`)"
        }
        "Go back to the Worker's options" => "Volver a las opciones del Worker",
        "How jobs did lately: how many ended and how, jobs per minute, time in the queue, and per Worker the CPU they really used against what was reserved" => {
            "Cómo han ido los trabajos últimamente: cuántos terminaron y cómo, trabajos por minuto, tiempo en cola y, por Worker, la CPU que usaron de verdad frente a la reservada"
        }
        "How long the code stays valid (e.g. 10m, 90s, 1h)" => {
            "Cuánto tiempo vale el código (por ejemplo 10m, 90s, 1h)"
        }
        "Inspect cluster nodes" => "Ver los nodos del clúster",
        "Inspect or empty the compilation cache" => "Ver o vaciar la caché de compilación",
        "Job ID or a unique prefix" => "ID del trabajo o un prefijo único",
        "Job type registered on the Worker (for example: echo, sleep)" => {
            "Tipo de trabajo registrado en el Worker (por ejemplo: echo, sleep)"
        }
        "Keep compiling on battery (it pauses by default)" => {
            "Seguir compilando con batería (por defecto se para)"
        }
        "Keep printing output until the job ends" => {
            "Seguir mostrando la salida hasta que termine el trabajo"
        }
        "Let a node that returned a wrong object compile again (check the machine first: its memory, its overclocking)" => {
            "Dejar que un nodo que devolvió un objeto malo vuelva a compilar (revisa antes el equipo: la memoria, el overclocking)"
        }
        "Let a drained node take jobs and compilation units again" => {
            "Dejar que un nodo drenado vuelva a recibir trabajos y unidades de compilación"
        }
        "Let a paired node launch builds that the Master distributes (`fusion build` on that machine, with its Worker running)" => {
            "Dejar que un nodo emparejado lance builds que reparte el Master (`fusion build` en ese equipo, con su Worker en marcha)"
        }
        "List paired workers and their current status" => {
            "Listar los Workers emparejados y su estado"
        }
        "List recent jobs" => "Listar los trabajos recientes",
        "List the Fusion Masters announced on the local network (mDNS)" => {
            "Listar los Masters de Fusion anunciados en la red local (mDNS)"
        }
        "List the compiler packages of this Master" => {
            "Listar los paquetes de compilador de este Master"
        }
        "Make a consistent copy of the Master's database (also while the Master runs). Without --output it goes to <data dir>/backups" => {
            "Hacer una copia coherente de la base de datos del Master (también con el Master en marcha). Sin --output va a <carpeta de datos>/backups"
        }
        "Master IP address. Optional: without it a new Worker finds the Master with mDNS, and a paired one tries the addresses where it last reached its Master, then mDNS. An IPv6 link-local address needs its interface: fe80::1%eth0" => {
            "IP del Master. Opcional: sin ella, un Worker nuevo busca el Master con mDNS, y uno emparejado prueba las direcciones donde lo encontró la última vez y después mDNS. Una dirección IPv6 de enlace local necesita su interfaz: fe80::1%eth0"
        }
        "Master to pair with when several are found on the network (instance name as `fusion worker discover` shows it). Only for a new Worker paired through mDNS" => {
            "Master con el que emparejarse si hay varios en la red (nombre de instancia como lo muestra `fusion worker discover`). Solo para un Worker nuevo emparejado por mDNS"
        }
        "Maximum compile time in seconds" => "Tiempo máximo de compilación, en segundos",
        "Maximum number of processes across all jobs" => {
            "Número máximo de procesos entre todos los trabajos"
        }
        "Maximum number of processes across all jobs. Default: 1024" => {
            "Número máximo de procesos entre todos los trabajos. Por defecto: 1024"
        }
        "Maximum number of processes for the job. Default: the Worker budget" => {
            "Número máximo de procesos del trabajo. Por defecto: el presupuesto del Worker"
        }
        "Maximum run time in seconds. Default: 3600, or the job type's maximum on the Worker if lower" => {
            "Tiempo máximo de ejecución, en segundos. Por defecto: 3600, o el máximo del tipo de trabajo en el Worker si es menor"
        }
        "Memory limit for the job (e.g. 512M, 2G), or auto: what the jobs of its type used, so several fit at once (one that needs more runs again without it), or all: the Worker budget. Default: auto" => {
            "Límite de memoria del trabajo (por ejemplo 512M, 2G), o auto: lo que usaron los trabajos de su tipo, para que quepan varios a la vez (uno que necesite más se repite sin él), o all: el presupuesto del Worker. Por defecto: auto"
        }
        "Node ID or name" => "ID o nombre del nodo",
        "Package a compiler (GCC) so Workers can compile with exactly it" => {
            "Empaquetar un compilador (GCC) para que los Workers compilen exactamente con él"
        }
        "Pair on first run, then reuse the saved identity and send heartbeats" => {
            "Emparejarse la primera vez; después, usar la identidad guardada y enviar latidos"
        }
        "Pairing code shown by `fusion master pair` (asked for if missing)" => {
            "Código de emparejamiento que muestra `fusion master pair` (se pide si falta)"
        }
        "Pause this machine's Worker because you need the computer: its jobs are frozen without losing their work (their timeouts stop), its compilation units go to other machines and the Master sends it nothing new. It stays paused, also after a restart, until `fusion worker resume`" => {
            "Pausar el Worker de este equipo porque necesitas el ordenador: sus trabajos se congelan sin perder lo hecho (sus tiempos máximos se paran), sus unidades de compilación van a otros equipos y el Master no le manda nada nuevo. Sigue en pausa, también tras reiniciar, hasta `fusion worker resume`"
        }
        "Print a job's output" => "Mostrar la salida de un trabajo",
        "Print help" => "Mostrar la ayuda",
        "Print this message or the help of the given subcommand(s)" => {
            "Mostrar este mensaje o la ayuda del subcomando o subcomandos dados"
        }
        "Print version" => "Mostrar la versión",
        "Put a copy made by `fusion master backup` back as the database. The Master must be stopped; the database it replaces is kept next to it" => {
            "Volver a poner como base de datos una copia hecha con `fusion master backup`. El Master tiene que estar parado; la base de datos que se sustituye se guarda al lado"
        }
        "Queue a job of a registered type on a Worker" => {
            "Poner en cola un trabajo de un tipo registrado en un Worker"
        }
        "Queue again a job that failed, timed out, was interrupted, rejected or cancelled (one more attempt)" => {
            "Volver a poner en cola un trabajo que falló, se pasó de tiempo, se interrumpió, se rechazó o se canceló (un intento más)"
        }
        "Compute it ahead, in case it is asked for later: it only uses free room on a Worker where its type is cacheable, is cancelled when that room is needed or after --useful-for, and the same request submitted later takes it over or reuses its result" => {
            "Calcularlo por adelantado, por si se pide luego: solo usa sitio libre en un Worker donde su tipo sea cacheable, se cancela cuando ese sitio hace falta o tras --useful-for, y la misma petición enviada después lo toma o reutiliza su resultado"
        }
        "With --speculative: how long it may be useful (e.g. 90s, 10m, 1h). Default: 10m" => {
            "Con --speculative: cuánto tiempo puede ser útil (p. ej. 90s, 10m, 1h). Por defecto: 10m"
        }
        "Not before this time: HH:MM (the next time the clock shows it) or \"YYYY-MM-DD HH:MM\". It waits in the queue without taking a Worker" => {
            "No antes de esta hora: HH:MM (la próxima vez que la marque el reloj) o \"AAAA-MM-DD HH:MM\". Espera en la cola sin ocupar ningún Worker"
        }
        "Not before this time: HH:MM (the next time the clock shows it) or \"YYYY-MM-DD HH:MM\". It is queued and returns without waiting" => {
            "No antes de esta hora: HH:MM (la próxima vez que la marque el reloj) o \"AAAA-MM-DD HH:MM\". Se pone en cola y vuelve sin esperar"
        }
        "Queue priority: higher goes first, then older" => {
            "Prioridad en la cola: primero la más alta y, a igualdad, el más antiguo"
        }
        "Reject a worker's pairing request" => {
            "Rechazar la petición de emparejamiento de un Worker"
        }
        "Requirement: accepted CPU architectures, comma-separated (e.g. x86_64,aarch64)" => {
            "Requisito: arquitecturas de CPU aceptadas, separadas por comas (por ejemplo x86_64,aarch64)"
        }
        "Requirement: the Worker must have at least this many logical CPUs" => {
            "Requisito: el Worker debe tener al menos estas CPU lógicas"
        }
        "Requirement: the Worker must have this much memory available (e.g. 4G)" => {
            "Requisito: el Worker debe tener esta memoria disponible (por ejemplo 4G)"
        }
        "This machine's applications (its menu, read without opening any): whether the Master may see or use them (off at first) and the ones that make room. Without an action, lists them" => {
            "Las aplicaciones de este equipo (su menú, leído sin abrir ninguna): si el Master puede verlas o usarlas (apagado al principio) y las que hacen sitio. Sin acción, las lista"
        }
        "off: the Master sees nothing; see: it sees their names; use: it may also open one, watch it and choose what is used for it; room or unroom ID: while that application is open, this machine takes no new jobs" => {
            "off: el Master no ve nada; see: ve sus nombres; use: además puede abrir una, observarla y elegir qué se usa con ella; room o unroom ID: mientras esa aplicación está abierta, este equipo no recibe trabajos nuevos"
        }
        "The application, for room and unroom" => "La aplicación, para room y unroom",
        "Resume a paused Worker: its jobs go on and it takes new work again" => {
            "Reanudar un Worker en pausa: sus trabajos siguen y vuelve a aceptar trabajo nuevo"
        }
        "Revoke a paired Worker: it is refused on every connection from now on, its open job channel is closed and its unfinished jobs are cancelled" => {
            "Revocar un Worker emparejado: desde ahora se rechaza en cada conexión, se cierra su canal de trabajos abierto y se cancelan sus trabajos sin terminar"
        }
        "Run Master operations" => "Operaciones del Master",
        "Run Worker operations" => "Operaciones del Worker",
        "Run a build with every compiler call going through Fusion's cache (for example: fusion build -- make -j8)" => {
            "Hacer un build con cada llamada al compilador pasando por la caché de Fusion (por ejemplo: fusion build -- make -j8)"
        }
        "Run jobs without limits if cgroups v2 cannot be used (not recommended)" => {
            "Ejecutar los trabajos sin límites si no se pueden usar los cgroups v2 (no recomendado)"
        }
        "SHA-256 fingerprint of the Master CA (pairing with manual approval, the original flow). Without it, a new Worker pairs with a code from `fusion master pair` and a paired one uses its saved CA" => {
            "Huella SHA-256 de la CA del Master (emparejamiento con aprobación manual, el método original). Sin ella, un Worker nuevo se empareja con un código de `fusion master pair` y uno emparejado usa la CA guardada"
        }
        "Seconds to listen for announcements" => "Segundos escuchando anuncios",
        "Select a legacy Worker identity when multiple saved identities exist" => {
            "Elegir una identidad antigua del Worker cuando hay varias guardadas"
        }
        "Send a node no new jobs or compilation units; it finishes what it has (for example, to update it). `fusion nodes list` says when it is done" => {
            "No mandar a un nodo más trabajos ni unidades de compilación; termina lo que tiene (por ejemplo, para actualizarlo). `fusion nodes list` dice cuándo ha acabado"
        }
        "Show a one-time code that pairs a new Worker, and wait for it" => {
            "Mostrar un código de un solo uso para emparejar un Worker nuevo, y esperarlo"
        }
        "Show detailed capabilities for a paired worker" => {
            "Mostrar las capacidades detalladas de un Worker emparejado"
        }
        "Show details of a job" => "Mostrar los detalles de un trabajo",
        "Most disk for the copies of job files this Worker keeps (e.g. 2G). Default: the lower of 5 GiB and 10 % of the free disk" => {
            "Disco máximo para las copias de archivos de trabajos que guarda este Worker (por ejemplo 2G). Por defecto, lo menor entre 5 GiB y el 10 % del disco libre"
        }
        "Copy a finished job's result files (its out/ folder) to a folder" => {
            "Copiar a una carpeta los archivos de resultado de un trabajo terminado (su carpeta out/)"
        }
        "Folder to copy them to (created if missing). Default: the job ID" => {
            "Carpeta a la que copiarlos (se crea si no existe). Por defecto, el ID del trabajo"
        }
        "Input file for the job, placed read-only in its in/ folder: PATH, or PATH=NAME to give it another name there. Repeat it for more files" => {
            "Archivo de entrada del trabajo, que se pone en solo lectura en su carpeta in/: RUTA, o RUTA=NOMBRE para darle otro nombre allí. Repítelo para más archivos"
        }
        "Show hardware capabilities for a paired worker" => {
            "Mostrar el hardware de un Worker emparejado"
        }
        "Show or change the language of Fusion's messages (en, es)" => {
            "Ver o cambiar el idioma de los mensajes de Fusion (en, es)"
        }
        "Show where the cache is and how big it is" => "Mostrar dónde está la caché y cuánto ocupa",
        "Show workers waiting for approval" => "Mostrar los Workers que esperan aprobación",
        "Start the Fusion Master services" => "Arrancar los servicios del Master de Fusion",
        "Still require `fusion master approve` after the code is used" => {
            "Pedir también `fusion master approve` después de usar el código"
        }
        "Stop a node from launching builds through the Master" => {
            "Impedir que un nodo lance builds a través del Master"
        }
        "Submit and manage remote jobs (run on the Master)" => {
            "Enviar y gestionar trabajos remotos (en el Master)"
        }
        "Testing only: announce other protocol versions (\"MIN-MAX\") or register like a Worker from before the version negotiation (\"legacy\")" => {
            "Solo para pruebas: anunciar otras versiones del protocolo (\"MIN-MAX\") o registrarse como un Worker de antes de la negociación de versiones (\"legacy\")"
        }
        "The build command and its arguments" => "El comando del build y sus argumentos",
        "The compiler call" => "La llamada al compilador",
        "The last this many minutes" => "Cuántos minutos hacia atrás mirar",
        "Time the calibration unit on a Worker and on this machine, with the same compiler, and compare them" => {
            "Medir la unidad de calibración en un Worker y en este equipo, con el mismo compilador, y compararlas"
        }
        "Times to retry the job (on another Worker if the Master chose it) when it fails for a cause in --retry-on. Default: 0, and 3 for each piece of a batch (--range)" => {
            "Veces que se reintenta el trabajo (en otro Worker si lo eligió el Master) cuando falla por una causa de --retry-on. Por defecto 0, y 3 en cada trozo de un lote (--range)"
        }
        "Make it a batch: one job per piece of this range (e.g. 1-100), each with {first} and {last} in its arguments replaced by its piece. Follow it with fusion batch show" => {
            "Hacerlo un lote: un trabajo por cada trozo de este rango (por ejemplo 1-100), con {first} y {last} de sus argumentos cambiados por su trozo. Síguelo con fusion batch show"
        }
        "Numbers per piece of a --range batch, or auto: pieces of about 3 s going by the last batches of the same type (1 the first time)" => {
            "Números por trozo de un lote --range, o auto: trozos de unos 3 s según los últimos lotes del mismo tipo (1 la primera vez)"
        }
        "Run it in the private network NAME, with the other jobs submitted with the same NAME while they run: each gets its own address there (10.77.0.x, in FUSION_NET_ADDRESS) and reaches nothing else. Its type must have \"sandbox\": true" => {
            "Ejecutarlo en la red privada NOMBRE, con los demás trabajos enviados con el mismo NOMBRE mientras corren: cada uno tiene allí su propia dirección (10.77.0.x, en FUSION_NET_ADDRESS) y no llega a nada más. Su tipo debe tener \"sandbox\": true"
        }
        "Follow and collect batches: jobs split into pieces (job submit --range)" => {
            "Seguir y recoger lotes: trabajos partidos en trozos (job submit --range)"
        }
        "How far a batch got: pieces done, waiting or failed, and where each ran" => {
            "Cómo va un lote: trozos hechos, en espera o fallidos, y dónde se hizo cada uno"
        }
        "Copy the results of all the pieces of a finished batch to one folder" => {
            "Copiar a una carpeta los resultados de todos los trozos de un lote terminado"
        }
        "Copy what there is of a batch that is not complete, saying what is missing" => {
            "Copiar lo que haya de un lote incompleto, diciendo qué falta"
        }
        "Queue again the pieces of a batch that failed, were cancelled or lost their files" => {
            "Poner otra vez en cola los trozos de un lote que fallaron, se cancelaron o perdieron sus archivos"
        }
        "Also read every result file whole and repeat the pieces with a damaged one" => {
            "Leer además entero cada archivo de resultado y repetir los trozos que tengan uno dañado"
        }
        "Batch ID or a unique prefix" => "ID del lote o un prefijo único",
        "Services: several processes of a program started together in one private network, each with its name there (run on the Master)" => {
            "Servicios: varios procesos de un programa arrancados juntos en una red privada, cada uno con su nombre en ella (en el Master)"
        }
        "Start every member of a service template (a JSON file with its name and roles)" => {
            "Arrancar todos los miembros de una plantilla de servicio (un archivo JSON con su nombre y sus roles)"
        }
        "The template file" => "El archivo de la plantilla",
        "Run a service template with a main: start it, show main's output, copy its results (its out/ folder) to a folder named after the service, stop everything when main ends and exit with its exit code. Ctrl+C stops the service" => {
            "Ejecutar una plantilla de servicio con main: arrancarla, mostrar la salida de main, copiar sus resultados (su carpeta out/) a una carpeta con el nombre del servicio, parar todo cuando main termina y salir con su código de salida. Ctrl+C para el servicio"
        }
        "Input file for main, placed read-only in its in/ folder: PATH, or PATH=NAME. Repeat it for more files" => {
            "Archivo de entrada para main, puesto de solo lectura en su carpeta in/: RUTA, o RUTA=NOMBRE. Repítelo para más archivos"
        }
        "Arguments added to main's" => "Argumentos añadidos a los de main",
        "List the latest services" => "Listar los últimos servicios",
        "Ray programs on the Workers, as a service (run on the Master)" => {
            "Programas de Ray en los Workers, como un servicio (en el Master)"
        }
        "Run a Ray script on a Ray cluster started for it on the Workers (their `ray` job type: a Python with Ray). Shows its output, copies its results (its out/ folder) to a folder named after the service and exits with its exit code" => {
            "Ejecutar un script de Ray en un clúster de Ray arrancado para él en los Workers (su tipo de trabajo `ray`: un Python con Ray). Muestra su salida, copia sus resultados (su carpeta out/) a una carpeta con el nombre del servicio y sale con su código de salida"
        }
        "The Python script; its ray.init() joins the cluster" => {
            "El script de Python; su ray.init() se une al clúster"
        }
        "Ray nodes besides the script's own, its head. Each takes a whole Worker" => {
            "Nodos de Ray además del propio del script, su cabeza. Cada uno ocupa un Worker entero"
        }
        "Arguments for the script" => "Argumentos para el script",
        "MPI programs on the Workers, as a group (run on the Master)" => {
            "Programas MPI en los Workers, como un grupo (en el Master)"
        }
        "Run an MPI program with mpirun on a group of Workers (their `mpi` job type: Open MPI's mpirun with \"adapter\": \"mpi\"), all started at once. Shows its output, copies its results (rank 0's out/ folder) to a folder named after the service and exits with its exit code" => {
            "Ejecutar un programa MPI con mpirun en un grupo de Workers (su tipo de trabajo `mpi`: el mpirun de Open MPI con \"adapter\": \"mpi\"), todos arrancados a la vez. Muestra su salida, copia sus resultados (la carpeta out/ del proceso 0) a una carpeta con el nombre del servicio y sale con su código de salida"
        }
        "The program: an executable built with Open MPI, or a Python script (.py). Every Worker of the group gets it" => {
            "El programa: un ejecutable compilado con Open MPI, o un script de Python (.py). Lo recibe cada Worker del grupo"
        }
        "MPI processes, one per Worker: rank 0 runs mpirun. Each takes a whole Worker" => {
            "Procesos MPI, uno por Worker: el proceso 0 ejecuta mpirun. Cada uno ocupa un Worker entero"
        }
        "Input file for every process, placed read-only in its in/ folder: PATH, or PATH=NAME. Repeat it for more files" => {
            "Archivo de entrada para cada proceso, puesto de solo lectura en su carpeta in/: RUTA, o RUTA=NOMBRE. Repítelo para más archivos"
        }
        "The Open MPI every Worker must have (default: this machine's, from mpirun --version), whole: e.g. \"Open MPI 4.1.6 (Debian OpenMPI)\"" => {
            "El Open MPI que debe tener cada Worker (por defecto: el de este equipo, según mpirun --version), entero: p. ej. \"Open MPI 4.1.6 (Debian OpenMPI)\""
        }
        "Arguments for the program" => "Argumentos para el programa",
        "Each member of a service: its name, address, Worker and state" => {
            "Cada miembro de un servicio: su nombre, dirección, Worker y estado"
        }
        "Service ID or a unique start of it" => "ID del servicio o un comienzo único de él",
        "Stop every member of a service" => "Parar todos los miembros de un servicio",
        "Check this Worker's job types (job-types.json and its sheets) as it would start them: whether each is ready or off and why, its sandbox, version and risks" => {
            "Comprobar los tipos de trabajo de este Worker (job-types.json y sus fichas) como los arrancaría: si cada uno está listo o apagado y por qué, su caja, versión y riesgos"
        }
        "Add a job type from its sheet (a JSON file that describes a command): shows the whole command and what a job may choose, and asks before authorising it on this machine. Being tried out: the format may change" => {
            "Añadir un tipo de trabajo con su ficha (un archivo JSON que describe una orden): enseña la orden entera y lo que un trabajo puede elegir, y pregunta antes de autorizarla en este equipo. En pruebas: el formato puede cambiar"
        }
        "The sheet" => "La ficha",
        "Absolute path of the program it runs here" => {
            "Ruta absoluta del programa que ejecuta en este equipo"
        }
        "Longest time a job of it may take, in seconds" => {
            "Tiempo máximo que puede durar un trabajo suyo, en segundos"
        }
        "A folder it can read, besides the system's. Repeat it for more" => {
            "Una carpeta que puede leer, además de las del sistema. Repítelo para más"
        }
        "Show it nothing else of the system: only its program, the libraries it uses and the --read-only folders. If its sheet is cacheable, its results also depend on what is in those folders" => {
            "No enseñarle nada más del sistema: solo su programa, las bibliotecas que usa y las carpetas de --read-only. Si su ficha es cacheable, sus resultados también dependen de lo que hay en esas carpetas"
        }
        "Authorise it without asking" => "Autorizarla sin preguntar",
        "Remove a sheet and its authorisation from this machine" => {
            "Quitar una ficha y su autorización de este equipo"
        }
        "Its name, as fusion worker types shows it" => {
            "Su nombre, como lo enseña fusion worker types"
        }
        "Job types described by a sheet: split a work, run it on the Workers and join its results (run on the Master). The format is on trial: it may still change" => {
            "Tipos de trabajo descritos por una ficha: parte un trabajo, lo ejecuta en los Workers y une sus resultados (se ejecuta en el Master). El formato está en pruebas: aún puede cambiar"
        }
        "Keep a sheet on this Master, to run it by its name" => {
            "Guarda una ficha en este Master, para usarla por su nombre"
        }
        "The .json sheet" => "La ficha .json",
        "The sheets kept, with what each one asks for" => {
            "Las fichas guardadas, con lo que pide cada una"
        }
        "Split a work, run it on the Workers that have that same sheet and join its results" => {
            "Parte un trabajo, lo ejecuta en los Workers que tienen esa misma ficha y une sus resultados"
        }
        "The name of a sheet kept with import, or a .json sheet" => {
            "El nombre de una ficha guardada con import, o una ficha .json"
        }
        "An input file (repeat it for more). A folder stands for the files right in it" => {
            "Un archivo de entrada (repítelo para poner más). Una carpeta vale por los archivos que tiene justo dentro"
        }
        "A value the sheet asks for (repeat it for more)" => {
            "Un valor que pide la ficha (repítelo para poner más)"
        }
        "Numbers in each piece, for a sheet that splits by range. Default: Fusion chooses" => {
            "Cuántos números van en cada trozo, si la ficha parte por \"range\". Por defecto: lo elige Fusion"
        }
        "Where the joined result goes: a new file or folder, as the sheet says" => {
            "Dónde va el resultado unido: un archivo o una carpeta nuevos, según la ficha"
        }
        "Queue it and return without waiting (join it later with fusion type collect)" => {
            "Ponerlo en cola y volver sin esperar (se une luego con fusion type collect)"
        }
        "Not before this time: HH:MM (the next time the clock shows it) or \"YYYY-MM-DD HH:MM\"" => {
            "No antes de esta hora: HH:MM (la próxima vez que la marque el reloj) o \"AAAA-MM-DD HH:MM\""
        }
        "Only on this Worker. Default: the Master chooses" => {
            "Solo en este Worker. Por defecto: elige el Master"
        }
        "Memory limit of each piece (e.g. 512M, 2G), or auto: what its pieces use, or all: the Worker budget. Default: auto" => {
            "Límite de memoria de cada trozo (por ejemplo 512M, 2G), o auto: lo que usan sus trozos, o all: el presupuesto del Worker. Por defecto: auto"
        }
        "CPU limit of each piece in cores (e.g. 1.5), or auto: what its pieces use, or all: the Worker budget. Default: auto" => {
            "Límite de CPU de cada trozo, en núcleos (por ejemplo 1.5), o auto: lo que usan sus trozos, o all: el presupuesto del Worker. Por defecto: auto"
        }
        "Join the results of a finished batch of a sheet" => {
            "Une los resultados de un lote terminado de una ficha"
        }
        "The batch, or the start of its identifier" => {
            "El lote, o el principio de su identificador"
        }
        "Render a Blender scene on the Workers (run on the Master): its resources must be packed in the .blend. Waits and copies the frames to a folder" => {
            "Renderizar una escena de Blender en los Workers (se ejecuta en el Master): sus recursos deben ir empaquetados en el .blend. Espera y copia los fotogramas a una carpeta"
        }
        "The .blend file" => "El archivo .blend",
        "Frames to render, e.g. 1-250. Default: the scene's own range" => {
            "Fotogramas a renderizar, p. ej. 1-250. Por defecto: el rango de la escena"
        }
        "Frames per piece: each free Worker takes the next piece. Default: two pieces per connected Worker (one piece with one Worker)" => {
            "Fotogramas por trozo: cada Worker libre coge el siguiente trozo. Por defecto: dos trozos por Worker conectado (un trozo con un solo Worker)"
        }
        "The Blender on this machine that checks the scene first" => {
            "El Blender de este equipo que comprueba antes la escena"
        }
        "Blender version the Workers must have. Default: the one of --blender" => {
            "Versión de Blender que deben tener los Workers. Por defecto: la de --blender"
        }
        "Folder for the frames (created if missing). Default: NAME-frames here" => {
            "Carpeta para los fotogramas (se crea si falta). Por defecto: NOMBRE-frames aquí"
        }
        "Queue it and return without waiting (collect it later with fusion batch fetch)" => {
            "Ponerlo en cola y volver sin esperar (se recoge luego con fusion batch fetch)"
        }
        "Seconds each piece may take" => "Segundos que puede tardar cada trozo",
        "Times to retry a piece whose Worker went away" => {
            "Veces que se reintenta un trozo cuyo Worker se fue"
        }
        "Cancel the pieces of a batch that have not finished" => {
            "Cancelar los trozos de un lote que no han terminado"
        }
        "Folder to copy them to (created if missing). Default: the batch ID" => {
            "Carpeta a la que copiarlos (se crea si no existe). Por defecto, el ID del lote"
        }
        "Total CPUs all jobs may use together (e.g. 2.5)" => {
            "CPU que pueden usar entre todos los trabajos (por ejemplo 2.5)"
        }
        "Total CPUs all jobs may use together (e.g. 2.5). Default: all but one" => {
            "CPU que pueden usar entre todos los trabajos (por ejemplo 2.5). Por defecto: todas menos una"
        }
        "Total memory all jobs may use together (e.g. 4G)" => {
            "Memoria que pueden usar entre todos los trabajos (por ejemplo 4G)"
        }
        "Total memory all jobs may use together (e.g. 4G). Default: half the RAM" => {
            "Memoria que pueden usar entre todos los trabajos (por ejemplo 4G). Por defecto: la mitad de la RAM"
        }
        "Worker node ID or name" => "ID o nombre del Worker",
        "Also show the result as a desktop notification (for the menu)" => {
            "Muestra además el resultado como aviso en el escritorio (para el menú)"
        }
        "Check this machine and say what stops Fusion from working here and how to fix it. Changes nothing" => {
            "Revisa este equipo y dice qué impide que Fusion funcione aquí y cómo arreglarlo. No cambia nada"
        }
        "Data folder, when it is not the usual one (the installed services' own folders are read from them)" => {
            "Carpeta de datos, si no es la de siempre (la de los servicios instalados se lee de ellos)"
        }
        "Install the Master as a user service (systemd) that starts with your session and restarts if it stops. Takes the options of `fusion master start`" => {
            "Instala el Master como servicio de usuario (systemd), que arranca con tu sesión y se reinicia si se para. Acepta las opciones de `fusion master start`"
        }
        "Install this Worker as a user service (systemd) that starts with your session and restarts if it stops. Takes the options of `fusion worker join`; pair it with `fusion worker join` first" => {
            "Instala este Worker como servicio de usuario (systemd), que arranca con tu sesión y se reinicia si se para. Acepta las opciones de `fusion worker join`; antes emparéjalo con `fusion worker join`"
        }
        "Print the service file instead of installing it" => {
            "Muestra el archivo del servicio en vez de instalarlo"
        }
        "Stop and remove the service of `fusion master install`" => {
            "Para y quita el servicio de `fusion master install`"
        }
        "Stop and remove the service of `fusion worker install`" => {
            "Para y quita el servicio de `fusion worker install`"
        }
        "The options of `fusion master start` it runs with" => {
            "Las opciones de `fusion master start` con las que se ejecuta"
        }
        "The options of `fusion worker join` it runs with" => {
            "Las opciones de `fusion worker join` con las que se ejecuta"
        }
        "Worker node ID or name. Without it, the Master chooses one that runs the job type and meets the requirements, with room in its budget (see `fusion job show`)" => {
            "ID o nombre del Worker. Sin él, el Master elige uno que tenga el tipo de trabajo, cumpla los requisitos y tenga sitio en su presupuesto (ver `fusion job show`)"
        }
        "en (English) or es (Español). Without it, shows the current one" => {
            "en (English) o es (Español). Sin él, muestra el actual"
        }
        "Give the Workers a new Fusion program, signed by this Master, one at a time: drain, update, wait until it is back, undrain (D4). Stops at the first that fails. The Master must be running" => {
            "Da a los Workers un programa Fusion nuevo, firmado por este Master, de uno en uno: vaciar, actualizar, esperar a que vuelva, reactivar (D4). Para en el primero que falle. El Master debe estar en marcha"
        }
        "Go back to the program kept by the last update from the Master (and keep the current one, to go forward again)" => {
            "Vuelve al programa que guardó la última actualización del Master (y guarda el actual, para volver a avanzar)"
        }
        "Keep an encrypted copy of this Master (database and CA) on a Worker, once a day, to get it back if this machine breaks (S2)" => {
            "Guarda una copia cifrada de este Master (base de datos y CA) en un Worker, una vez al día, para recuperarlo si este equipo se rompe (S2)"
        }
        "Only these Workers (ID or name; repeatable). Default: all" => {
            "Solo estos Workers (ID o nombre; se puede repetir). Por defecto: todos"
        }
        "Put a copy back (database and CA) with its recovery key. The Master must be stopped; what it replaces is kept next to it" => {
            "Recupera una copia (base de datos y CA) con su clave de recuperación. El Master debe estar parado; lo que sustituye se guarda al lado"
        }
        "Send the copies to this Worker (ID or name). The first time it makes the recovery key and shows it: write it down away from this machine" => {
            "Envía las copias a este Worker (ID o nombre). La primera vez crea la clave de recuperación y la muestra: apúntala fuera de este equipo"
        }
        "Install new releases from GitHub by itself, then give them to the Workers. Without on or off, shows how it is and the last look" => {
            "Instala solo las versiones nuevas de GitHub y después se las da a los Workers. Sin on ni off, dice cómo está y la última búsqueda"
        }
        "Show the recovery key again" => "Muestra otra vez la clave de recuperación",
        "Stop sending copies (the Worker keeps the ones it has)" => {
            "Deja de enviar copias (el Worker guarda las que ya tiene)"
        }
        "The copy, from the Worker's master-copies folder" => {
            "La copia, de la carpeta master-copies del Worker"
        }
        "The program to give them. Default: this one" => {
            "El programa que se les da. Por defecto: este"
        }
        "Where the copies go and when the last one was kept" => {
            "Adónde van las copias y cuándo se guardó la última"
        }
        _ => return None,
    })
}

/// Ends the command with clap's error in Spanish; help and version are
/// printed as they are (their text is translated already).
pub fn exit(error: clap::Error) -> ! {
    use clap::error::ErrorKind::*;
    match error.kind() {
        DisplayHelp | DisplayHelpOnMissingArgumentOrSubcommand | DisplayVersion | Io | Format => {
            error.exit()
        }
        _ => error.apply::<Spanish>().exit(),
    }
}

/// clap's error as text, in the chosen language.
pub fn text(error: clap::Error) -> String {
    if fusion_i18n::is_es() {
        error.apply::<Spanish>().to_string()
    } else {
        error.to_string()
    }
}

/// clap's messages (clap_builder's RichFormatter) rebuilt in Spanish from
/// the error's context; without colours.
struct Spanish;

impl clap::error::ErrorFormatter for Spanish {
    fn format_error(error: &clap::error::Error<Self>) -> clap::builder::StyledStr {
        use clap::error::{ContextKind as K, ContextValue as V};
        let mut out = format!("error: {}", message(error));
        let mut first = true;
        for (kind, one, many) in [
            (
                K::SuggestedSubcommand,
                "existe un subcomando parecido",
                "existen subcomandos parecidos",
            ),
            (
                K::SuggestedArg,
                "existe un argumento parecido",
                "existen argumentos parecidos",
            ),
            (
                K::SuggestedValue,
                "existe un valor parecido",
                "existen valores parecidos",
            ),
        ] {
            let similar = match error.get(kind) {
                Some(V::String(value)) => format!("{one}: '{value}'"),
                Some(V::Strings(values)) if values.len() == 1 => format!("{one}: '{}'", values[0]),
                Some(V::Strings(values)) if !values.is_empty() => {
                    format!("{many}: '{}'", values.join("', '"))
                }
                _ => continue,
            };
            out.push_str(if first { "\n\n" } else { "\n" });
            first = false;
            out.push_str(&format!("  consejo: {similar}"));
        }
        if let Some(V::StyledStrs(tips)) = error.get(K::Suggested) {
            if first {
                out.push('\n');
            }
            for tip in tips {
                let tip = tip
                    .to_string()
                    .replace("to pass '", "para pasar '")
                    .replace("' as a value, use '", "' como valor, usa '");
                out.push_str(&format!("\n  consejo: {tip}"));
            }
        }
        if let Some(V::StyledStr(usage)) = error.get(K::Usage) {
            out.push_str("\n\n");
            out.push_str(&format!("Uso: {}", usage_es(&usage.to_string())));
        }
        out.push_str("\n\nPara más información, prueba '--help'.\n");
        out.into()
    }
}

fn message(error: &clap::error::Error<Spanish>) -> String {
    use clap::error::{ContextKind as K, ContextValue as V, ErrorKind::*};
    let text = |kind| match error.get(kind) {
        Some(V::String(value)) => Some(value.clone()),
        _ => None,
    };
    let number = |kind| match error.get(kind) {
        Some(V::Number(value)) => Some(*value),
        _ => None,
    };
    let given = |n: isize| {
        if n == 1 {
            "se dio 1".to_owned()
        } else {
            format!("se dieron {n}")
        }
    };
    let list = |kind, name: &str| match error.get(kind) {
        Some(V::Strings(values)) if !values.is_empty() => {
            format!("\n  [{name}: {}]", values.join(", "))
        }
        _ => String::new(),
    };
    let arg = text(K::InvalidArg);
    let value = text(K::InvalidValue);
    let said = match error.kind() {
        UnknownArgument => arg.map(|arg| format!("argumento inesperado '{arg}'")),
        InvalidSubcommand => {
            text(K::InvalidSubcommand).map(|sub| format!("subcomando desconocido '{sub}'"))
        }
        NoEquals => arg.map(|arg| format!("hace falta un signo igual para dar valores a '{arg}'")),
        InvalidValue => match (arg, value) {
            (Some(arg), Some(value)) if value.is_empty() => {
                Some(format!("'{arg}' necesita un valor y no se dio ninguno"))
            }
            (Some(arg), Some(value)) => Some(format!(
                "valor no válido '{value}' para '{arg}'{}",
                list(K::ValidValue, "valores posibles")
            )),
            _ => None,
        },
        ValueValidation => match (arg, value) {
            (Some(arg), Some(value)) => Some(match std::error::Error::source(error) {
                Some(source) => format!("valor no válido '{value}' para '{arg}': {source}"),
                None => format!("valor no válido '{value}' para '{arg}'"),
            }),
            _ => None,
        },
        MissingRequiredArgument => match error.get(K::InvalidArg) {
            Some(V::Strings(args)) => Some(format!(
                "faltan estos argumentos obligatorios:\n  {}",
                args.join("\n  ")
            )),
            _ => None,
        },
        MissingSubcommand => text(K::InvalidSubcommand).map(|sub| {
            format!(
                "'{sub}' necesita un subcomando y no se dio ninguno{}",
                list(K::ValidSubcommand, "subcomandos")
            )
        }),
        TooManyValues => match (arg, value) {
            (Some(arg), Some(value)) => Some(format!(
                "valor inesperado '{value}' para '{arg}'; no se esperaban más"
            )),
            _ => None,
        },
        TooFewValues => match (arg, number(K::ActualNumValues), number(K::MinValues)) {
            (Some(arg), Some(actual), Some(min)) => Some(format!(
                "'{arg}' necesita {min} valores; solo {}",
                given(actual)
            )),
            _ => None,
        },
        WrongNumberOfValues => match (
            arg,
            number(K::ActualNumValues),
            number(K::ExpectedNumValues),
        ) {
            (Some(arg), Some(actual), Some(expected)) => Some(format!(
                "'{arg}' necesita {expected} valores, pero {}",
                given(actual)
            )),
            _ => None,
        },
        ArgumentConflict => {
            let mut prior = error.get(K::PriorArg);
            let start = match (&arg, text(K::InvalidSubcommand)) {
                (Some(arg), _) if prior == Some(&V::String(arg.clone())) => {
                    prior = None;
                    Some(format!(
                        "el argumento '{arg}' no se puede usar más de una vez"
                    ))
                }
                (Some(arg), _) => Some(format!("el argumento '{arg}' no se puede usar con")),
                (None, Some(sub)) => Some(format!("el subcomando '{sub}' no se puede usar con")),
                (None, None) => None,
            };
            start.map(|start| match prior {
                Some(V::Strings(values)) => {
                    format!("{start}:\n  {}", values.join("\n  "))
                }
                Some(V::String(value)) => format!("{start} '{value}'"),
                Some(_) => format!("{start} alguno de los otros argumentos dados"),
                None => start,
            })
        }
        _ => None,
    };
    said.unwrap_or_else(|| {
        match error.kind() {
            InvalidUtf8 => "un argumento no es UTF-8 válido",
            ArgumentConflict => "un argumento no se puede usar con otro dado",
            MissingRequiredArgument => "falta un argumento obligatorio",
            _ => "la orden no es válida",
        }
        .to_owned()
    })
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    fn error_for(args: &[&str]) -> String {
        let error = translate(crate::Cli::command())
            .try_get_matches_from(args)
            .expect_err("these arguments are wrong");
        error.apply::<Spanish>().to_string()
    }

    #[test]
    fn clap_errors_come_out_in_spanish() {
        let unknown = error_for(&["fusion", "--nope"]);
        assert!(
            unknown.starts_with("error: argumento inesperado '--nope'"),
            "{unknown}"
        );
        assert!(unknown.contains("\n\nUso: fusion <COMANDO>"), "{unknown}");
        assert!(
            unknown.ends_with("Para más información, prueba '--help'.\n"),
            "{unknown}"
        );

        let similar = error_for(&["fusion", "worker", "budget", "--cpu", "2"]);
        assert!(
            similar.contains("consejo: existe un argumento parecido: '--cpus'"),
            "{similar}"
        );

        let sub = error_for(&["fusion", "master", "stat"]);
        assert!(
            sub.starts_with("error: subcomando desconocido 'stat'"),
            "{sub}"
        );
        assert!(sub.contains("existen subcomandos parecidos"), "{sub}");

        let empty = error_for(&["fusion", "worker", "join", "1.2.3.4", "--code"]);
        assert!(
            empty.contains("necesita un valor y no se dio ninguno"),
            "{empty}"
        );

        let help = error_for(&["fusion", "worker", "budget", "--help"]);
        assert!(
            help.contains("Uso: fusion worker budget [OPCIONES]"),
            "{help}"
        );

        let submit = error_for(&["fusion", "job", "submit", "--help"]);
        assert!(submit.contains("[por defecto: 1]"), "{submit}");
        // A flag (--speculative) has no default shown, as in English.
        assert!(!submit.contains("[por defecto: false]"), "{submit}");
        assert!(
            submit.contains("[valores posibles: low, normal, high]"),
            "{submit}"
        );

        for text in [unknown, similar, sub, empty, help, submit] {
            for english in [
                "default:",
                "possible values",
                "Usage",
                "tip:",
                "For more",
                "found",
                "unexpected",
                "[OPTIONS]",
            ] {
                assert!(!text.contains(english), "{english} in {text}");
            }
        }
    }

    fn texts(cmd: &Command, out: &mut Vec<String>) {
        out.extend(cmd.get_about().map(ToString::to_string));
        out.extend(cmd.get_long_about().map(ToString::to_string));
        for arg in cmd.get_arguments() {
            out.extend(arg.get_help().map(ToString::to_string));
            out.extend(arg.get_long_help().map(ToString::to_string));
        }
        for sub in cmd.get_subcommands() {
            texts(sub, out);
        }
    }

    #[test]
    fn every_help_text_has_its_spanish() {
        let mut cmd = crate::Cli::command();
        cmd.build();
        let mut all = Vec::new();
        texts(&cmd, &mut all);
        all.sort();
        all.dedup();
        let missing: Vec<String> = all
            .into_iter()
            .filter(|text| es(text).is_none())
            .map(|text| format!("        {text:?} => \"\","))
            .collect();
        assert!(missing.is_empty(), "missing:\n{}", missing.join("\n"));
    }
}
