//! `fusion-app`: the dashboard of this machine's Master (or, without one,
//! its Worker's panel) in a window of its own instead of a browser tab.
//!
//!   fusion-app [URL]
//!
//! First it asks where to show it: in this window or in the usual browser
//! (this window costs much more memory), for this time or for good; a choice
//! for good is changed in the dashboard's settings. Without a URL it looks for the
//! Master's dashboard (127.0.0.1:50055) and then the Worker's panel
//! (127.0.0.1:50056); until one answers it says how to turn one on and keeps
//! looking every two seconds. Meanwhile it lists the Masters on the
//! network: with the code of `fusion master pair`, it pairs this machine as
//! a Worker and installs it as a service, without a terminal.

use std::fmt::Write as _;
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fusion_discovery::mdns::{self, DiscoveredMaster};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::unix::WindowExtUnix;
use tao::window::{Theme, WindowBuilder};
use wry::{WebViewBuilder, WebViewBuilderExtUnix};

/// Where the dashboards listen by default (fusion-master and fusion-worker
/// `DEFAULT_BIND`).
const MASTER: &str = "127.0.0.1:50055";
const WORKER: &str = "127.0.0.1:50056";
const RETRY: Duration = Duration::from_secs(2);
/// How long pairing may take before giving up.
const PAIRING: Duration = Duration::from_secs(60);

fn main() -> wry::Result<()> {
    // GTK draws the title bar; on some desktops (COSMIC) it ignores the
    // dark preference below, so ask for the dark theme unless one was set.
    if std::env::var_os("GTK_THEME").is_none() {
        // SAFETY: first thing in main, before GTK or any other thread starts.
        unsafe { std::env::set_var("GTK_THEME", "Adwaita:dark") };
    }
    let wanted = std::env::args().nth(1);
    // The page's buttons send "window" or "browser".
    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let sender = event_loop.create_proxy();
    // Pairing: the Masters seen (None while looking) and what it is doing.
    let masters: Arc<Mutex<Option<Vec<DiscoveredMaster>>>> = Arc::default();
    let mut status = String::new();
    let joining = Arc::new(AtomicBool::new(false));
    // A choice kept for good skips the question.
    let kept = fusion_i18n::open_in();
    let window = WindowBuilder::new()
        // For the browser, the window shows only if it has to wait.
        .with_visible(kept != Some("browser"))
        .with_title("Fusion")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(390.0, 500.0))
        // The dashboard is dark: a light title bar would stand out.
        .with_theme(Some(Theme::Dark))
        .build(&event_loop)
        .expect("opening the window");
    let webview = WebViewBuilder::new()
        .with_html(if kept.is_some() {
            String::new()
        } else {
            choice_page()
        })
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(request.body().clone());
        })
        .build_gtk(window.default_vbox().expect("the window's GTK box"))?;
    // None while asking; then Some(true) for the browser.
    let mut browser: Option<bool> = kept.map(|kept| kept == "browser");
    let mut shown = false;
    let mut waiting = false;
    if browser.is_some() {
        let _ = event_loop.create_proxy().send_event(String::new());
    }
    event_loop.run(move |event, _, control_flow| {
        *control_flow = if shown || browser.is_none() {
            ControlFlow::Wait
        } else {
            ControlFlow::WaitUntil(Instant::now() + RETRY)
        };
        let look = match event {
            Event::UserEvent(message) if message == "rescan" => {
                *masters.lock().expect("masters") = None;
                waiting = waiting && webview.load_html(&waiting_page(None, &status)).is_ok();
                let (masters, sender) = (masters.clone(), sender.clone());
                std::thread::spawn(move || {
                    let seen = mdns::browse(mdns::BROWSE_TIME, None).unwrap_or_default();
                    *masters.lock().expect("masters") = Some(seen);
                    let _ = sender.send_event("masters".to_owned());
                });
                false
            }
            Event::UserEvent(message) if message == "masters" || message.starts_with("status ") => {
                if let Some(text) = message.strip_prefix("status ") {
                    status = text.to_owned();
                }
                let seen = masters.lock().expect("masters").clone();
                waiting = waiting
                    && webview
                        .load_html(&waiting_page(seen.as_deref(), &status))
                        .is_ok();
                false
            }
            Event::UserEvent(message) if message.starts_with("join ") => {
                // "join <number in the list> <code>": the address comes from
                // what was found, never from the page.
                let mut parts = message.splitn(3, ' ').skip(1);
                let master = parts
                    .next()
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|index| {
                        masters
                            .lock()
                            .expect("masters")
                            .as_ref()?
                            .get(index)
                            .cloned()
                    });
                if let (Some(master), Some(code)) = (master, parts.next()) {
                    if !joining.swap(true, Ordering::SeqCst) {
                        let (code, sender, joining) =
                            (code.to_owned(), sender.clone(), joining.clone());
                        std::thread::spawn(move || {
                            let say = |text: String| {
                                let _ = sender.send_event(format!("status {text}"));
                            };
                            say(es("Uniéndose…", "Joining…").to_owned());
                            if let Err(error) = pair(&master, &code) {
                                say(error);
                            } else {
                                say(es("Hecho. Abriendo su panel…", "Done. Opening its panel…")
                                    .to_owned());
                            }
                            joining.store(false, Ordering::SeqCst);
                        });
                    }
                }
                false
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
                false
            }
            Event::UserEvent(choice) if browser.is_none() => {
                // "browser once", "window always"…
                let (place, keep) = choice.split_once(' ').unwrap_or((&choice, "once"));
                browser = Some(place == "browser");
                if keep == "always" {
                    let _ = fusion_i18n::set_open_in(place);
                }
                true
            }
            // The kept choice, sent above to start.
            Event::UserEvent(_) => !shown,
            // While pairing, the temporary Worker's panel is not the one.
            Event::NewEvents(_) => browser.is_some() && !shown && !joining.load(Ordering::SeqCst),
            _ => false,
        };
        if !look {
            return;
        }
        match (wanted.clone().or_else(found), browser) {
            (Some(url), Some(true)) => {
                let opened = std::process::Command::new("xdg-open").arg(&url).spawn();
                if opened.is_ok() {
                    *control_flow = ControlFlow::Exit;
                } else {
                    // No browser to hand it to: show it here.
                    browser = Some(false);
                    window.set_visible(true);
                    shown = webview.load_url(&url).is_ok();
                }
            }
            (Some(url), _) => shown = webview.load_url(&url).is_ok(),
            (None, _) if !waiting => {
                window.set_visible(true);
                waiting = webview.load_html(&waiting_page(None, &status)).is_ok();
                let _ = sender.send_event("rescan".to_owned());
            }
            (None, _) => {}
        }
    });
}

/// The first dashboard of this machine that answers.
fn found() -> Option<String> {
    [MASTER, WORKER]
        .into_iter()
        .find(|address| answers(address))
        .map(|address| format!("http://{address}/"))
}

/// Pairs this machine with `master` (`fusion worker join --code`), then,
/// once its panel answers, stops that Worker and installs it as a service.
fn pair(master: &DiscoveredMaster, code: &str) -> Result<(), String> {
    let address = master
        .addresses
        .first()
        .ok_or_else(|| {
            es(
                "Ese Master no dio ninguna dirección.",
                "That Master gave no address.",
            )
        })?
        .to_string();
    let port = master.pairing_port.unwrap_or(50054).to_string();
    let mut child = fusion()
        .args([
            "worker",
            "join",
            &address,
            "--code",
            code,
            "--code-port",
            &port,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("fusion: {error}"))?;
    let start = Instant::now();
    while !answers(WORKER) {
        if let Ok(Some(_)) = child.try_wait() {
            let mut error = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut error);
            }
            let last = error.lines().rfind(|line| !line.trim().is_empty());
            return Err(last.unwrap_or("fusion worker join failed").to_owned());
        }
        if start.elapsed() > PAIRING {
            let _ = child.kill();
            let _ = child.wait();
            return Err(es("No se emparejó en 60 s.", "It did not pair within 60 s.").to_owned());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let _ = child.kill();
    let _ = child.wait();
    // As a service from now on: it starts with the session, as `fusion worker install`.
    let installed = fusion()
        .args(["worker", "install"])
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("fusion: {error}"))?;
    if installed.status.success() {
        Ok(())
    } else {
        let error = String::from_utf8_lossy(&installed.stderr);
        Err(error
            .lines()
            .rfind(|line| !line.trim().is_empty())
            .unwrap_or("fusion worker install failed")
            .to_owned())
    }
}

/// `fusion` next to this program (both are installed together), else the PATH's.
fn fusion() -> Command {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("fusion")))
        .filter(|path| path.is_file());
    Command::new(beside.unwrap_or_else(|| "fusion".into()))
}

fn es(spanish: &'static str, english: &'static str) -> &'static str {
    if fusion_i18n::is_es() {
        spanish
    } else {
        english
    }
}

/// Text from the network or a program, made safe inside the page.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn answers(address: &str) -> bool {
    address.parse::<SocketAddr>().is_ok_and(|address| {
        TcpStream::connect_timeout(&address, Duration::from_millis(300)).is_ok()
    })
}

/// Shown first: where to open the dashboard.
fn choice_page() -> String {
    let (title, text, window, browser, once, always) = if fusion_i18n::is_es() {
        (
            "¿Dónde quieres ver Fusion?",
            "Esta ventana lleva dentro su propio navegador y usa unos 500 MB de memoria \
             mientras está abierta. En tu navegador de siempre es una pestaña más \
             (unos 50 MB), y esta ventana se cierra sola.",
            "En esta ventana (~500 MB)",
            "En mi navegador (~50 MB)",
            "Solo por esta vez (la próxima vez lo vuelve a preguntar)",
            "De manera persistente (se cambia en Ajustes del panel)",
        )
    } else {
        (
            "Where do you want to see Fusion?",
            "This window carries its own browser and uses about 500 MB of memory while \
             it is open. In your usual browser it is one more tab (about 50 MB), and \
             this window closes by itself.",
            "In this window (~500 MB)",
            "In my browser (~50 MB)",
            "Just this time (it asks again next time)",
            "For good (changed in the dashboard's Settings)",
        )
    };
    page(&format!(
        "<h1>{title}</h1><p>{text}</p>\
         <fieldset><label><input type=radio name=keep value=once checked> {once}</label>\
         <label><input type=radio name=keep value=always> {always}</label></fieldset>\
         <script>function pick(place){{window.ipc.postMessage(place+' '+\
         document.querySelector('input[name=keep]:checked').value)}}</script>\
         <div class=row><button class=main autofocus onclick=\"pick('browser')\">{browser}</button>\
         <button onclick=\"pick('window')\">{window}</button></div>"
    ))
}

/// Shown while no dashboard answers: how to turn one on, and the Masters
/// on the network to join (`None` while looking for them).
fn waiting_page(masters: Option<&[DiscoveredMaster]>, status: &str) -> String {
    let (title, text, master, worker) = if fusion_i18n::is_es() {
        (
            "Buscando Fusion en este equipo…",
            "No contesta ningún panel. Enciende uno y esta ventana lo abrirá sola:",
            "en el equipo del Master",
            "en un equipo con solo un Worker",
        )
    } else {
        (
            "Looking for Fusion on this machine…",
            "No dashboard answers. Turn one on and this window opens it by itself:",
            "on the Master's machine",
            "on a machine with only a Worker",
        )
    };
    let join_title = es(
        "Unir este equipo como Worker",
        "Join this machine as a Worker",
    );
    let join_text = es(
        "En el equipo del Master, ejecuta <code>fusion master pair</code> y escribe aquí el código que muestra. Este equipo quedará como Worker, con un servicio que arranca con la sesión.",
        "On the Master's machine, run <code>fusion master pair</code> and type the code it shows here. This machine becomes a Worker, with a service that starts with the session.",
    );
    let list = match masters {
        None => format!(
            "<p>{}</p>",
            es(
                "Buscando Masters en la red…",
                "Looking for Masters on the network…"
            )
        ),
        Some([]) => format!(
            "<p>{}</p>",
            es(
                "No se ve ningún Master en la red local. Comprueba que el Master está encendido y en la misma red.",
                "No Master is seen on the local network. Check that the Master is on and on the same network.",
            )
        ),
        Some(masters) => masters.iter().enumerate().fold(
            String::new(),
            |mut out, (index, found)| {
                let _ = write!(
                    out,
                    "<form class=master onsubmit=\"join({index},this.code.value);return false\">\
                     <p><b>{name}</b> <span class=dim>{ca} {prefix}…</span></p>\
                     <div class=row><input name=code required autocomplete=off \
                     placeholder=\"123-456\" aria-label=\"{code}\">\
                     <button class=main>{button}</button></div></form>",
                    name = escape(&found.instance),
                    ca = es("huella de la CA:", "CA fingerprint:"),
                    prefix = escape(&found.ca_prefix),
                    code = es("Código", "Code"),
                    button = es("Unirse", "Join"),
                );
                out
            },
        ),
    };
    page(&format!(
        "<h1>{title}</h1><p>{text}</p><ul>\
         <li>{master}: <code>fusion master start --dashboard</code></li>\
         <li>{worker}: <code>fusion worker join … --dashboard</code></li></ul>\
         <h2>{join_title}</h2><p>{join_text}</p>{list}\
         <p class=status role=status>{status}</p>\
         <button onclick=\"window.ipc.postMessage('rescan')\">{again}</button>\
         <script>function join(i,code){{window.ipc.postMessage('join '+i+' '+code.trim())}}</script>",
        status = escape(status),
        again = es("Buscar otra vez", "Look again"),
    ))
}

/// The dashboard's look (crates/fusion-master/src/dashboard): its VT323
/// font, dark blue and raised frames, around `body`.
fn page(body: &str) -> String {
    const FONT: &[u8] = include_bytes!("../../../crates/fusion-master/src/dashboard/vt323.woff2");
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><style>\
         @font-face{{font-family:VT323;src:url(data:font/woff2;base64,{font}) format('woff2')}}\
         html{{font-size:clamp(125%,1.6vw,170%)}}\
         body{{margin:0;min-height:100vh;display:grid;place-items:center;background:oklch(14.4% .019 261);\
         color:oklch(92.9% .013 256);font:1rem/1.3 VT323,ui-monospace,monospace}}\
         .win{{width:min(46rem,94vw);background:oklch(18.3% .031 263);border:2px solid;\
         border-color:oklch(58% .03 257) oklch(10% .015 261) oklch(10% .015 261) oklch(58% .03 257)}}\
         .bar{{background:oklch(28.2% .091 268);padding:2px 12px;font-size:1.2rem;\
         border-bottom:2px solid oklch(10% .015 261)}}\
         .body{{padding:16px 24px 24px}}\
         h2{{font-size:1.44rem;font-weight:400;margin:1.2em 0 .3em;color:oklch(79.7% .134 212)}}\
         .master{{margin:.6em 0;padding:8px 12px;background:oklch(23.8% .041 259)}}\
         .master p{{margin:0 0 .4em}}.dim{{color:oklch(71.1% .035 257)}}.status{{color:oklch(83.7% .164 84)}}\
         input[name=code]{{width:9em;height:auto;font:inherit;padding:0 8px;color:inherit;\
         background:oklch(14.4% .019 261);border:2px solid;\
         border-color:oklch(10% .015 261) oklch(58% .03 257) oklch(58% .03 257) oklch(10% .015 261)}}\
         h1{{font-size:1.728rem;font-weight:400;margin:.2em 0 .5em;color:oklch(77.3% .153 163)}}\
         p{{color:oklch(84% .02 257)}}\
         fieldset,code{{background:oklch(14.4% .019 261);border:2px solid;\
         border-color:oklch(10% .015 261) oklch(58% .03 257) oklch(58% .03 257) oklch(10% .015 261)}}\
         fieldset{{margin:1em 0;padding:8px 12px}}code{{font:inherit;padding:0 6px;color:oklch(79.7% .134 212)}}\
         label{{display:flex;gap:10px;align-items:center;margin:.3em 0;cursor:pointer}}\
         input{{width:20px;height:20px;accent-color:oklch(54.6% .215 263)}}\
         .row{{display:flex;flex-wrap:wrap;gap:12px}}\
         button{{font:inherit;min-height:44px;padding:0 16px;cursor:pointer;color:inherit;\
         background:oklch(23.8% .041 259);border:2px solid;\
         border-color:oklch(58% .03 257) oklch(10% .015 261) oklch(10% .015 261) oklch(58% .03 257)}}\
         button:hover{{background:oklch(28% .047 259)}}\
         button.main{{background:oklch(54.6% .215 263);color:oklch(99% .005 263)}}\
         button:active{{border-color:oklch(10% .015 261) oklch(58% .03 257) oklch(58% .03 257) oklch(10% .015 261);\
         transform:translateY(1px)}}\
         :focus-visible{{outline:2px solid oklch(71.4% .143 255);outline-offset:2px}}\
         </style></head><body><main class=win><div class=bar>Fusion</div>\
         <div class=body>{body}</div></main></body></html>",
        font = base64(FONT)
    )
}

/// Standard base64, for the font inside the page.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, byte)| n | (u32::from(*byte) << (16 - 8 * i)));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                ABC[((n >> (18 - 6 * i)) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_port_does_not_answer_and_an_open_one_does() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let open = listener.local_addr().expect("addr").to_string();
        assert!(answers(&open));
        drop(listener);
        assert!(!answers(&open));
        assert!(!answers("not an address"));
    }

    #[test]
    fn the_choice_page_sends_both_answers() {
        let page = choice_page();
        assert!(page.contains("pick('browser')"));
        assert!(page.contains("pick('window')"));
        assert!(page.contains("value=always"));
        assert!(page.contains("500 MB"));
    }

    #[test]
    fn the_waiting_page_says_how_to_turn_a_dashboard_on() {
        let page = waiting_page(None, "");
        assert!(page.contains("fusion master start --dashboard"));
        assert!(page.contains("--dashboard</code>"));
    }

    #[test]
    fn the_masters_found_are_listed_with_their_name_escaped() {
        let found = DiscoveredMaster {
            instance: "<b>pc</b>".to_owned(),
            ca_prefix: "177d172987ec9e6e".to_owned(),
            node_port: 50052,
            pairing_port: Some(50054),
            approval_port: None,
            addresses: Vec::new(),
        };
        let page = waiting_page(Some(&[found]), "<x>");
        assert!(page.contains("join(0,"));
        assert!(page.contains("&lt;b&gt;pc&lt;/b&gt;"));
        assert!(!page.contains("<b>pc</b>"));
        assert!(page.contains("&lt;x&gt;"));
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
