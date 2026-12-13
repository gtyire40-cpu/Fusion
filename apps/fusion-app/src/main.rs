//! `fusion-app`: the dashboard of this machine's Master (or, without one,
//! its Worker's panel) in a window of its own instead of a browser tab.
//!
//!   fusion-app [URL]
//!
//! Without a URL it looks for the Master's dashboard (127.0.0.1:50055) and
//! then the Worker's panel (127.0.0.1:50056); until one answers it says how
//! to turn one on and keeps looking every two seconds.

use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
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
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Fusion")
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(390.0, 500.0))
        // The dashboard is dark: a light title bar would stand out.
        .with_theme(Some(Theme::Dark))
        .build(&event_loop)
        .expect("opening the window");
    let first = wanted.clone().or_else(found);
    let builder = WebViewBuilder::new();
    let builder = match &first {
        Some(url) => builder.with_url(url),
        None => builder.with_html(waiting_page()),
    };
    let vbox = window.default_vbox().expect("the window's GTK box");
    let webview = builder.build_gtk(vbox)?;
    let mut shown = first.is_some();
    event_loop.run(move |event, _, control_flow| {
        *control_flow = if shown {
            ControlFlow::Wait
        } else {
            ControlFlow::WaitUntil(Instant::now() + RETRY)
        };
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            Event::NewEvents(_) if !shown => {
                if let Some(url) = found() {
                    shown = webview.load_url(&url).is_ok();
                }
            }
            _ => {}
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
    fn the_waiting_page_says_how_to_turn_a_dashboard_on() {
        let page = waiting_page();
        assert!(page.contains("fusion master start --dashboard"));
        assert!(page.contains("--dashboard</code>"));
    }
}
