//! DriveLens for the desktop: a window that lists your drives, scans the one you pick, and shows
//! the same dashboard as the PowerShell version. The page talks to this program through a custom
//! protocol inside the window, so nothing listens on the network.

#![windows_subsystem = "windows"]

mod delete;
mod rules;
mod safety;
mod scan;
mod win;

use std::borrow::Cow;
use std::hash::{BuildHasher, RandomState};
use std::os::windows::process::CommandExt;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::json;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::http::{Request, Response};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

use delete::{Job, Mode};

const TEMPLATE: &str = include_str!("../../template.html");
const DRIVES: &str = include_str!("drives.html");
const ORIGIN: &str = "http://drivelens.localhost";

#[derive(Default)]
struct State {
    drive: String,
    report: Option<scan::Report>,
    protection: Option<Arc<safety::Protection>>,
    version: u32,
    scanning: bool,
    error: String,
}

struct App {
    state: Mutex<State>,
    progress: scan::Progress,
    job: Arc<Job>,
    token: String,
    data_dir: String,
    log_file: String,
    exe_dir: String,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn reply(status: u16, kind: &str, body: impl Into<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header("Content-Type", kind)
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .header(
            "Content-Security-Policy",
            "frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        )
        .body(Cow::Owned(body.into()))
        .unwrap_or_else(|_| Response::new(Cow::Borrowed(&b""[..])))
}

fn ok_json(v: serde_json::Value) -> Response<Cow<'static, [u8]>> {
    reply(200, "application/json", v.to_string())
}

fn err_json(status: u16, message: &str) -> Response<Cow<'static, [u8]>> {
    reply(
        status,
        "application/json",
        json!({"ok": false, "error": message}).to_string(),
    )
}

/// Decodes one form or query value: "+" is a space, %XX a byte.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => match (hex(b[i + 1]), hex(b[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

fn pairs(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (decode(k), decode(v)),
            None => (decode(p), String::new()),
        })
        .collect()
}

impl App {
    fn server_json(&self) -> String {
        json!({"token": self.token, "version": lock(&self.state).version, "desktop": true})
            .to_string()
    }

    fn handle(self: &Arc<Self>, req: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
        let route = req.uri().path().to_string();
        let query = pairs(req.uri().query().unwrap_or(""));
        let arg = |k: &str| query.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        match route.as_str() {
            "/" => {
                return reply(
                    200,
                    "text/html; charset=utf-8",
                    DRIVES.replace("/*__SERVER__*/null", &self.server_json()),
                )
            }
            "/report" => {
                let st = lock(&self.state);
                return match &st.report {
                    Some(r) => {
                        let server =
                            json!({"token": self.token, "version": st.version, "desktop": true})
                                .to_string();
                        reply(
                            200,
                            "text/html; charset=utf-8",
                            TEMPLATE
                                .replace("/*__DATA__*/null", &r.json)
                                .replace("/*__SERVER__*/null", &server),
                        )
                    }
                    None => reply(
                        200,
                        "text/html; charset=utf-8",
                        DRIVES.replace(
                            "/*__SERVER__*/null",
                            &json!({"token": self.token, "version": st.version, "desktop": true})
                                .to_string(),
                        ),
                    ),
                };
            }
            _ => {}
        }
        if arg("t").as_deref() != Some(self.token.as_str()) {
            return err_json(403, "This page is out of date. Restart DriveLens.");
        }
        let post = req.method() == "POST";
        if post {
            // Changing anything needs a POST with our own header, from our own page.
            let header = |n: &str| {
                req.headers()
                    .get(n)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
            };
            let origin = header("origin");
            if header("x-drivelens") != "1" || !(origin.is_empty() || origin == ORIGIN) {
                return err_json(403, "Refused.");
            }
        }
        let body = String::from_utf8_lossy(req.body()).into_owned();
        match (route.as_str(), post) {
            ("/api/ping", _) => ok_json(json!({"ok": true, "version": lock(&self.state).version})),
            ("/api/drives", _) => self.drives(),
            ("/api/status", _) => {
                let st = lock(&self.state);
                ok_json(
                    json!({"ok": true, "scanning": st.scanning, "files": self.progress.files.load(Relaxed),
                    "bytes": self.progress.bytes.load(Relaxed), "version": st.version, "error": st.error}),
                )
            }
            ("/api/scan", true) => {
                let drive = pairs(&body)
                    .into_iter()
                    .find(|(k, _)| k == "drive")
                    .map(|(_, v)| v)
                    .unwrap_or_default();
                match win::drives()
                    .into_iter()
                    .find(|d| d.letter.eq_ignore_ascii_case(&drive))
                {
                    Some(d) => self.start_scan(d.letter),
                    None => err_json(400, "That drive isn't available."),
                }
            }
            ("/api/rescan", _) => {
                let drive = lock(&self.state).drive.clone();
                if drive.is_empty() {
                    return err_json(400, "Pick a drive first.");
                }
                self.start_scan(drive)
            }
            ("/api/open", _) => self.open(arg("p"), arg("mode")),
            ("/api/job", _) => {
                let j = &self.job;
                let running = j.running.load(Relaxed);
                let summary = if running {
                    None
                } else {
                    lock(&j.summary).clone()
                };
                let summary: serde_json::Value = summary
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or(serde_json::Value::Null);
                ok_json(
                    json!({"ok": true, "running": running, "files": j.files.load(Relaxed), "bytes": j.bytes.load(Relaxed),
                    "failed": j.failed.load(Relaxed), "current": *lock(&j.current), "summary": summary}),
                )
            }
            ("/api/delete", true) => match self.start_delete(&body) {
                Ok(()) => ok_json(json!({"ok": true})),
                Err(e) => err_json(409, &e),
            },
            ("/api/cancel", true) => {
                self.job.cancel.store(true, Relaxed);
                ok_json(json!({"ok": true}))
            }
            ("/api/elevate", true) => {
                if self.job.running.load(Relaxed) {
                    return err_json(409, "Wait for the delete to finish.");
                }
                if win::relaunch_as_admin() {
                    std::process::exit(0);
                }
                err_json(409, "Windows didn't restart DriveLens as administrator.")
            }
            _ => reply(404, "text/plain", "Not found"),
        }
    }

    fn drives(&self) -> Response<Cow<'static, [u8]>> {
        let system = std::env::var("SystemDrive").unwrap_or_default();
        let list: Vec<_> = win::drives()
            .iter()
            .filter(|d| d.kind != "Network drive")
            .map(|d| {
                json!({"letter": d.letter, "label": d.label, "fs": d.file_system, "kind": d.kind,
                "total": d.total, "free": d.free, "system": d.letter.eq_ignore_ascii_case(&system)})
            })
            .collect();
        let st = lock(&self.state);
        let current = if st.report.is_some() {
            st.drive.clone()
        } else {
            String::new()
        };
        ok_json(json!({"ok": true, "isAdmin": win::is_admin(), "drives": list, "current": current}))
    }

    fn start_scan(self: &Arc<Self>, drive: String) -> Response<Cow<'static, [u8]>> {
        if self.job.running.load(Relaxed) {
            return err_json(409, "Wait for the delete to finish.");
        }
        {
            let mut st = lock(&self.state);
            if st.scanning {
                return ok_json(json!({"ok": true}));
            }
            st.scanning = true;
            st.error.clear();
        }
        self.progress.files.store(0, Relaxed);
        self.progress.bytes.store(0, Relaxed);
        let app = Arc::clone(self);
        std::thread::spawn(move || {
            let result = app.scan(&drive);
            let mut st = lock(&app.state);
            match result {
                Ok((report, protection)) => {
                    st.drive = drive;
                    st.report = Some(report);
                    st.protection = Some(Arc::new(protection));
                    st.version += 1;
                }
                Err(e) => st.error = e,
            }
            st.scanning = false;
        });
        ok_json(json!({"ok": true}))
    }

    fn scan(&self, drive: &str) -> Result<(scan::Report, safety::Protection), String> {
        let env = rules::Env::detect(drive);
        let rules = rules::load(&env)?;
        let protection =
            safety::Protection::new(&env, &rules, &[self.exe_dir.clone(), self.data_dir.clone()]);
        let cx = scan::Context {
            drive,
            env: &env,
            rules: &rules,
            protection: &protection,
            log_file: &self.log_file,
        };
        let report = scan::run(&cx, &self.progress)?;
        Ok((report, protection))
    }

    fn open(&self, p: Option<String>, mode: Option<String>) -> Response<Cow<'static, [u8]>> {
        let Some(mut p) = p else {
            return err_json(400, "Bad request.");
        };
        let known = lock(&self.state)
            .report
            .as_ref()
            .is_some_and(|r| r.allowed.contains_key(&p.to_lowercase()));
        if !known {
            return err_json(403, "That location isn't part of this scan.");
        }
        if p.len() == 2 {
            p.push('\\');
        }
        let Ok(md) = std::fs::symlink_metadata(&p) else {
            return err_json(
                404,
                "That location no longer exists. It may have been deleted since the scan.",
            );
        };
        let select = md.is_file() || mode.as_deref() == Some("select");
        let arg = if select && p.len() > 3 {
            format!("/select,\"{}\"", p.trim_end_matches('\\'))
        } else {
            format!("\"{p}\"")
        };
        match std::process::Command::new("explorer.exe")
            .raw_arg(arg)
            .spawn()
        {
            Ok(_) => ok_json(json!({"ok": true})),
            Err(e) => err_json(500, &format!("Couldn't open File Explorer: {e}")),
        }
    }

    /// Body: i=<mode>|<path>&i=... Each item is checked again here, whatever the page said:
    /// it must be in the scan, and its action must allow the mode.
    fn start_delete(&self, body: &str) -> Result<(), String> {
        let st = lock(&self.state);
        if st.scanning {
            return Err("Wait for the scan to finish.".into());
        }
        let (Some(report), Some(protection)) = (&st.report, &st.protection) else {
            return Err("Scan a drive first.".into());
        };
        let drive = st.drive.clone();
        let mut items = Vec::new();
        let mut recycle_bytes = 0u64;
        let mut seen = std::collections::HashSet::new();
        for (k, v) in pairs(body) {
            if k != "i" {
                continue;
            }
            let (mode, p) = v.split_once('|').ok_or("Bad request.")?;
            if !seen.insert(p.to_lowercase()) {
                continue;
            }
            if mode == "bin" {
                if !p.eq_ignore_ascii_case(&drive) {
                    return Err("Bad request.".into());
                }
                items.push((Mode::Bin, drive.clone()));
                continue;
            }
            let Some((path, size)) = report.allowed.get(&p.to_lowercase()) else {
                return Err(format!("{p} isn't part of this scan."));
            };
            let mode = match (
                protection.action_for(path, &report.rule_acts).as_str(),
                mode,
            ) {
                ("clean", "clean") => Mode::Clean,
                ("cleanold", "clean") => Mode::CleanOld,
                ("clean" | "cleanold", _) => return Err(format!("{path} can only be cleared.")),
                ("remove", "recycle") => {
                    recycle_bytes += size;
                    Mode::Recycle
                }
                ("remove", "delete") => Mode::Delete,
                ("remove", _) => return Err("Bad request.".into()),
                ("bin", _) => {
                    return Err(format!(
                        "{path} can't be deleted from DriveLens. Use Empty Recycle Bin."
                    ))
                }
                _ => {
                    return Err(format!(
                        "{path} can't be deleted from DriveLens. See the reason shown for it."
                    ))
                }
            };
            items.push((mode, path.clone()));
            if items.len() > 500 {
                return Err("Too many items at once.".into());
            }
        }
        if items.is_empty() {
            return Err("Nothing to delete.".into());
        }
        if recycle_bytes > 0 {
            let room = win::bin_room(&drive);
            if room == -2 {
                return Err("This drive's Recycle Bin deletes files immediately, so nothing can be recycled. Choose Delete permanently instead.".into());
            }
            if room >= 0 && recycle_bytes > room as u64 {
                return Err(format!(
                    "The Recycle Bin only has room for {:.1} GB, but this is {:.1} GB. Windows would erase older items for good to make room. Empty the Recycle Bin first, or choose Delete permanently.",
                    room as f64 / win::GIB,
                    recycle_bytes as f64 / win::GIB
                ));
            }
        }
        drop(st);
        self.job.begin(items, drive, self.log_file.clone())
    }
}

fn main() {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let data_dir = format!(r"{local}\DriveLens");
    let _ = std::fs::create_dir_all(&data_dir);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let token = format!(
        "{:016x}{:016x}",
        RandomState::new().hash_one(1u8),
        RandomState::new().hash_one(2u8)
    );
    let app = Arc::new(App {
        state: Mutex::new(State::default()),
        progress: scan::Progress::default(),
        job: Arc::new(Job::default()),
        token,
        log_file: format!(r"{data_dir}\DriveLens-Deletions.log"),
        data_dir: data_dir.clone(),
        exe_dir,
    });

    // drivelens.exe --scan C: --out report.json writes the report without a window, so the
    // port can be checked against DriveLens.ps1 on the same drive.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--scan") {
        let drive = args.get(i + 1).cloned().unwrap_or_default().to_uppercase();
        let out = args
            .iter()
            .position(|a| a == "--out")
            .and_then(|o| args.get(o + 1));
        let code = match (app.scan(&drive), out) {
            (Ok((report, _)), Some(out)) => match std::fs::write(out, report.json) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("Couldn't write {out}: {e}");
                    1
                }
            },
            (Ok(_), None) => {
                eprintln!("Pass --out <file>.");
                2
            }
            (Err(e), _) => {
                eprintln!("{e}");
                1
            }
        };
        std::process::exit(code);
    }

    let event_loop = EventLoopBuilder::new().build();
    let window = match WindowBuilder::new()
        .with_title("DriveLens")
        .with_inner_size(tao::dpi::LogicalSize::new(1280.0, 880.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(720.0, 560.0))
        .build(&event_loop)
    {
        Ok(w) => w,
        Err(e) => {
            fatal(&format!("DriveLens couldn't open its window: {e}"));
            return;
        }
    };

    // WebView2 keeps its data here, so DriveLens also works from a read-only folder such as Program Files.
    let mut context = WebContext::new(Some(format!(r"{data_dir}\WebView2").into()));
    let handler_app = Arc::clone(&app);
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_custom_protocol("drivelens".into(), move |_id, req| handler_app.handle(req))
        .with_url("drivelens://localhost/")
        // Only DriveLens's own pages load in the window; other links open in the browser.
        .with_navigation_handler(|url| {
            let own = url.starts_with(ORIGIN);
            if !own {
                win::open_url(&url);
            }
            own
        })
        .with_new_window_req_handler(|url, _| {
            win::open_url(&url);
            NewWindowResponse::Deny
        })
        .with_devtools(cfg!(debug_assertions))
        .build(&window);
    let webview = match webview {
        Ok(w) => w,
        Err(e) => {
            fatal(&format!("DriveLens needs Microsoft Edge WebView2, which comes with Windows 11. It couldn't start it: {e}"));
            return;
        }
    };

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let _keep = &webview;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            // Let a running delete stop at a safe point rather than mid-folder.
            if app.job.running.load(Relaxed) {
                app.job.cancel.store(true, Relaxed);
                for _ in 0..100 {
                    if !app.job.running.load(Relaxed) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            *flow = ControlFlow::Exit;
        }
    });
}

fn fatal(message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
    let text = win::wide(message);
    let title = win::wide("DriveLens");
    // SAFETY: both strings are NUL-terminated; no owner window.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_ICONERROR,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_form_values() {
        assert_eq!(decode("a+b%7Cc%3A%5Cx"), r"a b|c:\x");
        assert_eq!(decode("%E2%9C%93"), "✓");
        assert_eq!(decode("100%"), "100%");
    }

    fn app() -> Arc<App> {
        Arc::new(App {
            state: Mutex::new(State::default()),
            progress: scan::Progress::default(),
            job: Arc::new(Job::default()),
            token: "secret".into(),
            data_dir: String::new(),
            log_file: String::new(),
            exe_dir: String::new(),
        })
    }

    fn call(
        app: &Arc<App>,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (u16, String) {
        let mut b = Request::builder()
            .method(method)
            .uri(format!("drivelens://localhost{uri}"));
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let r = app.handle(b.body(body.as_bytes().to_vec()).expect("valid request"));
        (
            r.status().as_u16(),
            String::from_utf8_lossy(r.body()).into_owned(),
        )
    }

    const OWN: [(&str, &str); 2] = [("X-DriveLens", "1"), ("Origin", ORIGIN)];

    #[test]
    fn serves_the_drive_picker_with_its_key() {
        let a = app();
        let (status, html) = call(&a, "GET", "/", &[], "");
        assert_eq!(status, 200);
        assert!(html.contains(r#""token":"secret""#) && html.contains("Which drive"));
        // Before any scan, the report page falls back to the picker.
        assert!(call(&a, "GET", "/report", &[], "")
            .1
            .contains("Which drive"));
    }

    #[test]
    fn lists_the_drives() {
        let (status, body) = call(&app(), "GET", "/api/drives?t=secret", &[], "");
        assert_eq!(status, 200);
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        assert!(body.contains(&format!(r#""letter":"{system}""#)), "{body}");
    }

    #[test]
    fn refuses_a_wrong_key_and_requests_from_elsewhere() {
        let a = app();
        assert_eq!(call(&a, "GET", "/api/drives?t=wrong", &[], "").0, 403);
        let body = r"i=delete%7CC%3A%5CWindows";
        assert_eq!(
            call(&a, "POST", "/api/delete?t=secret", &[], body).0,
            403,
            "no header"
        );
        let elsewhere = [("X-DriveLens", "1"), ("Origin", "https://example.com")];
        assert_eq!(
            call(&a, "POST", "/api/delete?t=secret", &elsewhere, body).0,
            403,
            "another site"
        );
        // GET never deletes: there is no GET route for it.
        assert_eq!(call(&a, "GET", "/api/delete?t=secret", &[], "").0, 404);
    }

    #[test]
    fn deletes_nothing_before_a_scan_and_rejects_unknown_drives() {
        let a = app();
        let (status, body) = call(
            &a,
            "POST",
            "/api/delete?t=secret",
            &OWN,
            r"i=delete%7CC%3A%5CWindows",
        );
        assert_eq!(status, 409);
        assert!(body.contains("Scan a drive first"), "{body}");
        let (status, _) = call(&a, "POST", "/api/scan?t=secret", &OWN, "drive=Q%3A");
        assert!(status == 400 || win::drives().iter().any(|d| d.letter == "Q:"));
    }
}
