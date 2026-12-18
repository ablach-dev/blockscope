#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod items;
mod scan;
mod update;
use base64::{Engine, engine::general_purpose::STANDARD};
use scan::Progress;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
    thread,
    time::Instant,
};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::platform::windows::WindowExtWindows;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Icon, ResizeDirection, WindowBuilder},
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
};
use wry::{WebContext, WebViewBuilder, WebViewExtWindows};

struct Scan {
    started: Instant,
    root: PathBuf,
    progress: Arc<Progress>,
    worker: Option<thread::JoinHandle<std::io::Result<u128>>>,
    session: u64,
    error: Option<String>,
    elapsed: u128,
}
impl Scan {
    fn new(root: PathBuf, session: u64) -> Self {
        let progress = Arc::new(Progress::default());
        let p = progress.clone();
        let start = Instant::now();
        let path = root.clone();
        let worker = thread::Builder::new()
            .stack_size(32 << 20)
            .spawn(move || {
                p.walk(&path)?;
                Ok(start.elapsed().as_millis())
            })
            .unwrap();
        Self {
            started: start,
            root,
            progress,
            worker: Some(worker),
            session,
            error: None,
            elapsed: 0,
        }
    }
    fn view(&mut self, id: usize) -> Value {
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            match self.worker.take().unwrap().join().unwrap() {
                Ok(result) => self.elapsed = result,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(e) = &self.error {
            return json!({"error":e});
        }
        let live = self.worker.is_some();
        let elapsed = if live {
            self.started.elapsed().as_millis()
        } else {
            self.elapsed
        };
        self.progress.snapshot(id, live, elapsed, self.session)
    }
    fn selection(&self, request: &str) -> Result<(usize, usize, String), String> {
        let (session, folder, slot, name): (u64, usize, usize, String) =
            serde_json::from_str(request).map_err(|e| e.to_string())?;
        if session != self.session {
            return Err("Scan changed. Select the item again.".into());
        }
        Ok((folder, slot, name))
    }
    fn item(&self, request: &str) -> Result<(PathBuf, String), String> {
        let (folder, slot, name) = self.selection(request)?;
        Ok((self.progress.target(&self.root, folder, slot)?, name))
    }
}
impl Drop for Scan {
    fn drop(&mut self) {
        self.progress.stop.store(true, Relaxed);
    }
}

fn app_icon() -> Icon {
    let mut pixels = vec![0; 36 * 36 * 4];
    for (x, y, w, h) in [
        (0, 0, 16, 16),
        (20, 0, 16, 7),
        (20, 11, 16, 5),
        (0, 20, 7, 16),
        (11, 20, 5, 16),
        (20, 20, 16, 16),
    ] {
        for row in y..y + h {
            for col in x..x + w {
                let i = (row * 36 + col) * 4;
                pixels[i..i + 4].fill(255);
            }
        }
    }
    Icon::from_rgba(pixels, 36, 36).unwrap()
}

enum AppEvent {
    Request((u64, String, String)),
    Checked(u64, Option<update::Release>),
    Downloaded(u64, std::io::Result<tempfile::NamedTempFile>),
    Recycled(u64, Result<(), String>),
}

fn center_window(window: &tao::window::Window) {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromWindow(window.hwnd() as _, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
    }
    let area = info.rcWork;
    // Center the visible client area, not Windows' asymmetric resize frame.
    let size = window.inner_size();
    let width = area.right - area.left;
    let height = area.bottom - area.top;
    let w = width.min(size.width as i32);
    let h = height.min(size.height as i32);
    if w != size.width as i32 || h != size.height as i32 {
        window.set_inner_size(tao::dpi::PhysicalSize::new(w as u32, h as u32));
    }
    let (dx, dy) = match (window.inner_position(), window.outer_position()) {
        (Ok(inner), Ok(outer)) => (inner.x - outer.x, inner.y - outer.y),
        _ => (0, 0),
    };
    window.set_outer_position(tao::dpi::PhysicalPosition::new(
        area.left + (width - w) / 2 - dx,
        area.top + (height - h) / 2 - dy,
    ));
}

fn install_update(
    window: &tao::window::Window,
    source: &std::path::Path,
) -> std::io::Result<Option<PathBuf>> {
    // On Windows self-replacement renames the running executable.
    let original = std::env::current_exe()?;
    if self_replace::self_replace(source).is_ok() {
        return Ok(Some(original));
    }
    let Some(dest) = rfd::FileDialog::new()
        .set_parent(window)
        .set_title("Choose a writable location for the update")
        .set_file_name("Blockscope.exe")
        .add_filter("Windows application", &["exe"])
        .save_file()
    else {
        return Ok(None);
    };
    update::save_copy(source, &dest)?;
    Ok(Some(dest))
}

fn main() -> wry::Result<()> {
    let mut events = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = events.create_proxy();
    let window = WindowBuilder::new()
        .with_title("Blockscope")
        .with_visible(false)
        .with_background_color((0, 0, 0, 255))
        .with_decorations(false)
        .with_window_icon(Some(app_icon()))
        .with_inner_size(LogicalSize::new(1240., 840.))
        .with_min_inner_size(LogicalSize::new(650., 480.))
        .build(&events)
        .unwrap();
    center_window(&window);
    let html = include_str!("index.html")
        .replace(
            "FONT_DATA",
            &STANDARD.encode(include_bytes!("../pixel.woff2")),
        )
        .replace("APP_VERSION", env!("CARGO_PKG_VERSION"))
        .replace("FONT_LICENSE", include_str!("../FONT-LICENSE.txt"));
    let initial_navigation = std::cell::Cell::new(true);
    let profile = tempfile::Builder::new().prefix("Blockscope-").tempdir()?;
    let mut context = WebContext::new(Some(profile.path().to_owned()));
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(html)
        .with_navigation_handler(move |_| initial_navigation.replace(false))
        .with_background_color((0, 0, 0, 255))
        .with_ipc_handler(move |request| {
            if let Ok(message) = serde_json::from_str(request.body()) {
                let _ = proxy.send_event(AppEvent::Request(message));
            }
        })
        .build(&window)?;
    let updates = events.create_proxy();
    let mut available: Option<update::Release> = None;
    let mut scan: Option<Scan> = None;
    let mut maximized = false;
    let mut recycling = false;
    let mut close_after_recycle = false;
    // WebView2 keeps its profile locked until the browser process exits.
    let mut pid = 0;
    let browser = unsafe {
        view.webview()
            .BrowserProcessId(&mut pid)
            .ok()
            .map(|_| OpenProcess(PROCESS_SYNCHRONIZE, 0, pid))
            .filter(|h| !h.is_null())
    };
    events.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if recycling { close_after_recycle=true; } else { *flow=ControlFlow::Exit; }
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => {
                let next = window.is_maximized();
                if maximized != next {
                    maximized = next;
                    let _ = view.evaluate_script(&format!("setMaximized({next})"));
                }
            }
            Event::UserEvent(AppEvent::Checked(id, release)) => {
                available = release;
                let version = available.as_ref().map(|r| r.version.to_string());
                let _ = view.evaluate_script(&format!("receive({id},{})", json!(version)));
            }
            Event::UserEvent(AppEvent::Downloaded(id, result)) => {
                let response = match result {
                    Err(e) => json!({"error":format!("Download failed: {e}")}),
                    Ok(file) => match install_update(&window, file.path()) {
                        Ok(Some(path)) => {
                            window.set_visible(false);
                            match std::process::Command::new(&path).spawn() {
                                Ok(_) => {
                                    *flow = ControlFlow::Exit;
                                    return;
                                }
                                Err(e) => {
                                    window.set_visible(true);
                                    json!({"title":"Update installed","message":format!("Could not restart automatically: {e}. Open {} manually.",path.display())})
                                }
                            }
                        }
                        Ok(None) => json!({"title":"Update canceled","message":"The current version is still in use."}),
                        Err(e) => json!({"error":format!("Could not install the update: {e}")}),
                    }
                };
                let _ = view.evaluate_script(&format!("receive({id},{response})"));
            }
            Event::UserEvent(AppEvent::Recycled(id,result))=>{
                recycling=false;
                if close_after_recycle {
                    *flow=ControlFlow::Exit;
                    return;
                }
                let response=match result{
                    Ok(())=>json!(true),
                    Err(error)=>json!({"error":error}),
                };
                let _=view.evaluate_script(&format!("receive({id},{response})"));
            }
            Event::UserEvent(AppEvent::Request((id, route, path))) => {
                let result = match route.as_str() {
                    "ready" => {
                        window.set_visible(true);
                        Value::Null
                    }
                    "checkUpdate" => {
                        let check = updates.clone();
                        thread::spawn(move || {
                            let _ = check.send_event(AppEvent::Checked(id,update::Release::latest()));
                        });
                        return;
                    }
                    "installUpdate" if recycling => json!({"error":"Finish moving the item to the Recycle Bin before updating."}),
                    "installUpdate" => {
                        if let Some(release) = available.take() {
                            let done = updates.clone();
                            thread::spawn(move || {
                                let _ = done.send_event(AppEvent::Downloaded(id,release.download()));
                            });
                            return;
                        }
                        json!({"error":"No verified release is available."})
                    }
                    "close" => {
                        if recycling {close_after_recycle=true;} else {*flow=ControlFlow::Exit;}
                        return;
                    }
                    "scan" | "clear" | "rename" | "recycle" if recycling => {
                        json!({"error":"Wait for the current Recycle Bin operation to finish."})
                    }
                    "recycle" => {
                        let selection=scan.as_ref().ok_or("No active scan".to_owned()).and_then(|s|s.selection(&path).map(|target|(s,target)));
                        match selection {
                            Err(error)=>json!({"error":error}),
                            Ok((s,(folder,slot,_)))=>{
                                let progress=s.progress.clone();
                                let root=s.root.clone();
                                let done=updates.clone();
                                recycling=true;
                                thread::spawn(move||{
                                    let result=progress.target(&root,folder,slot).and_then(|item|{
                                        items::action("recycle",&item,"")?;
                                        progress.remove(folder,slot);
                                        Ok(())
                                    });
                                    let _=done.send_event(AppEvent::Recycled(id,result));
                                });
                                return;
                            }
                        }
                    }
                    "minimize" => {
                        window.set_minimized(true);
                        Value::Null
                    }
                    "maximize" => {
                        window.set_maximized(!window.is_maximized());
                        Value::Null
                    }
                    "drag" => {
                        let _ = window.drag_window();
                        Value::Null
                    }
                    "resize" => {
                        use ResizeDirection::*;
                        let edge = match path.as_str() {
                            "n" => North,
                            "s" => South,
                            "w" => West,
                            "e" => East,
                            "nw" => NorthWest,
                            "ne" => NorthEast,
                            "sw" => SouthWest,
                            "se" => SouthEast,
                            _ => return,
                        };
                        let _ = window.drag_resize_window(edge);
                        Value::Null
                    }
                    "clear" => {
                        scan = None;
                        Value::Null
                    }
                    "details" | "open" | "copy" | "copyPath" | "rename" | "reveal" => {
                        let result = scan
                            .as_ref()
                            .ok_or_else(|| "No active scan".to_string())
                            .and_then(|s| s.item(&path))
                            .and_then(|(item, name)| items::action(&route, &item, &name));
                        match result {
                            Err(error) => json!({"error":error}),
                            Ok(value) => {
                                if route == "rename" {
                                    let root = scan.as_ref().unwrap().root.clone();
                                    scan = Some(Scan::new(root, id));
                                }
                                value
                            }
                        }
                    }
                    "explore" => {
                        if let Some(s) = &scan {
                            match std::process::Command::new("explorer.exe")
                                .arg(&s.root)
                                .spawn()
                            {
                                Ok(_) => Value::Null,
                                Err(e) => json!({"error":e.to_string()}),
                            }
                        } else {
                            Value::Null
                        }
                    }
                    "pick" => json!(
                        rfd::FileDialog::new()
                            .set_parent(&window)
                            .set_title("Select a folder or drive")
                            .pick_folder()
                            .map(|p| p.to_string_lossy().into_owned())
                    ),
                    "scan" => {
                        let path = PathBuf::from(path);
                        if path.is_absolute() {
                            scan = Some(Scan::new(path, id));
                            json!(true)
                        } else {
                            json!({"error":"Enter an absolute folder or drive path."})
                        }
                    }
                    "stop" => {
                        if let Some(s) = &scan {
                            s.progress.stop.store(true, Relaxed);
                        }
                        json!(true)
                    }
                    _ => match (route.parse(), scan.as_mut()) {
                        (Ok(folder), Some(scan)) => scan.view(folder),
                        _ => json!({"error":"Choose a folder before scanning."}),
                    },
                };
                let _ = view.evaluate_script(&format!("receive({id},{result})"));
            }
            _ => {}
        }
    });
    window.set_visible(false);
    drop(scan);
    drop(view);
    drop(context);
    drop(window);
    if let Some(handle) = browser {
        unsafe {
            WaitForSingleObject(handle, 5000);
            CloseHandle(handle);
        }
    }
    drop(profile);
    Ok(())
}
