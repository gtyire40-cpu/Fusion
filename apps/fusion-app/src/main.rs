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
//! looking every two seconds.

use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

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
            Event::NewEvents(_) => browser.is_some() && !shown,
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
                waiting = webview.load_html(&waiting_page()).is_ok();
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
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><style>\
         body{{background:#0b0f0b;color:#7dff8a;font:16px monospace;padding:3em}}\
         button{{background:#0b0f0b;color:#7dff8a;border:1px solid #7dff8a;font:16px monospace;\
         padding:.8em 1.4em;margin:1em 1em 0 0;cursor:pointer}}\
         button:hover,button:focus{{background:#7dff8a;color:#0b0f0b}}\
         label{{display:block;margin:.6em 0;cursor:pointer}}</style></head><body>\
         <h1>{title}</h1><p>{text}</p>\
         <label><input type=radio name=keep value=once checked> {once}</label>\
         <label><input type=radio name=keep value=always> {always}</label>\
         <script>function pick(place){{window.ipc.postMessage(place+' '+\
         document.querySelector('input[name=keep]:checked').value)}}</script>\
         <button autofocus onclick=\"pick('browser')\">{browser}</button>\
         <button onclick=\"pick('window')\">{window}</button></body></html>"
    )
}

/// Shown while no dashboard answers.
fn waiting_page() -> String {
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
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><style>\
         body{{background:#0b0f0b;color:#7dff8a;font:16px monospace;padding:3em}}\
         code{{color:#fff}}</style></head><body><h1>{title}</h1><p>{text}</p><ul>\
         <li>{master}: <code>fusion master start --dashboard</code></li>\
         <li>{worker}: <code>fusion worker join … --dashboard</code></li></ul></body></html>"
    )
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
        let page = waiting_page();
        assert!(page.contains("fusion master start --dashboard"));
        assert!(page.contains("--dashboard</code>"));
    }
}
