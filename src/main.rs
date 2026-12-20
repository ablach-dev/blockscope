#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod chrome;
mod dialogs;
mod duplicates;
mod home;
mod items;
mod review;
mod scan;
mod tree;
mod update;
use dialogs::{Dialog, Item};
use eframe::egui::*;
use scan::Progress;
use serde_json::{Value, json};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
    thread,
    time::Instant,
};
use tree::Action;

struct Scan {
    started: Instant,
    root: PathBuf,
    progress: Arc<Progress>,
    worker: Option<thread::JoinHandle<std::io::Result<u128>>>,
    session: u64,
    error: Option<String>,
    elapsed: u128,
    stopped: bool,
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
            stopped: false,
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
}
impl Drop for Scan {
    fn drop(&mut self) {
        self.progress.stop.store(true, Relaxed);
    }
}

const LOGO: [(usize, usize, usize, usize); 6] = [
    (0, 0, 16, 16),
    (20, 0, 16, 7),
    (20, 11, 16, 5),
    (0, 20, 7, 16),
    (11, 20, 5, 16),
    (20, 20, 16, 16),
];

fn app_icon() -> IconData {
    let mut pixels = vec![0; 36 * 36 * 4];
    for (x, y, w, h) in LOGO {
        for row in y..y + h {
            for col in x..x + w {
                let i = (row * 36 + col) * 4;
                pixels[i..i + 4].fill(255);
            }
        }
    }
    IconData {
        rgba: pixels,
        width: 36,
        height: 36,
    }
}

fn install_update(
    window: &eframe::Frame,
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

enum Event {
    Checked(Option<update::Release>),
    Downloaded(std::io::Result<tempfile::NamedTempFile>),
    Recycling(usize, usize),
    Recycled(usize, usize, Option<String>),
}

struct App {
    scan: Option<Scan>,
    session: u64,
    tree: tree::Tree,
    dialog: Option<Dialog>,
    release: Option<update::Release>,
    recycling: Option<(String, Instant)>,
    toast: Option<(String, Instant)>,
    closing: bool,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        chrome::setup(cc);
        let (tx, rx) = mpsc::channel();
        let app = Self {
            scan: None,
            session: 0,
            tree: tree::Tree::default(),
            dialog: None,
            release: None,
            recycling: None,
            toast: None,
            closing: false,
            tx,
            rx,
        };
        app.background(&cc.egui_ctx, || Event::Checked(update::Release::latest()));
        app
    }

    fn background(&self, ctx: &Context, task: impl FnOnce() -> Event + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(task());
            ctx.request_repaint();
        });
    }

    fn reset(&mut self, path: Option<PathBuf>) {
        self.session += 1;
        self.tree = tree::Tree::default();
        self.scan = path.map(|root| Scan::new(root, self.session));
        self.toast = None;
    }

    fn event(&mut self, event: Event, ctx: &Context, window: &eframe::Frame) {
        match event {
            Event::Checked(release) => self.release = release,
            Event::Downloaded(result) => {
                self.dialog = match result.and_then(|file| install_update(window, file.path())) {
                    Ok(Some(path)) => match Command::new(&path).spawn() {
                        Ok(_) => {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                            None
                        }
                        Err(e) => Some(Dialog::Message(
                            "Update installed",
                            format!(
                                "Could not restart automatically: {e}. Open {} manually.",
                                path.display()
                            ),
                        )),
                    },
                    Ok(None) => None,
                    Err(error) => Some(Dialog::Message("Update failed", error.to_string())),
                };
            }
            Event::Recycling(done, total) => {
                if let Some((message, _)) = &mut self.recycling {
                    *message = format!("{done} of {total} processed");
                }
            }
            Event::Recycled(done, total, error) => {
                if self.closing {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                self.recycling = None;
                if done > 0 {
                    self.tree.invalidate();
                }
                if let Some(error) = error {
                    self.dialog = Some(Dialog::Message(
                        "Cleanup incomplete",
                        format!("{done} of {total} moved. {error}"),
                    ));
                } else {
                    self.toast = Some((
                        format!(
                            "Moved to Recycle Bin  ·  {done} {}",
                            if done == 1 { "file or folder" } else { "files" }
                        ),
                        Instant::now(),
                    ));
                }
            }
        }
    }

    fn action(
        &mut self,
        action: Action,
        ctx: &Context,
        window: &eframe::Frame,
    ) -> Result<(), String> {
        if self.recycling.is_some() && !matches!(action, Action::Stop | Action::Explore) {
            return Ok(());
        }
        match action {
            Action::Batch(items, delete) => {
                self.dialog = Some(if delete {
                    Dialog::BatchConfirm(items)
                } else {
                    Dialog::BatchMenu(items, ctx.pointer_interact_pos().unwrap_or_default())
                })
            }
            Action::Filters(filters) => self.dialog = Some(Dialog::Filters(filters)),
            Action::Review(files) => {
                let scan = self.scan.as_ref().unwrap();
                self.dialog = Some(Dialog::Review(review::Review::new(
                    ctx,
                    scan.root.clone(),
                    scan.progress.clone(),
                    files,
                )));
            }
            Action::Pick => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_parent(window)
                    .set_title("Select a folder or drive")
                    .pick_folder()
                {
                    self.reset(Some(path));
                }
            }
            Action::Clear => self.reset(None),
            Action::Refresh => self.reset(self.scan.as_ref().map(|s| s.root.clone())),
            Action::Explore => {
                if let Some(scan) = &self.scan {
                    Command::new("explorer.exe")
                        .arg(&scan.root)
                        .spawn()
                        .map_err(|e| e.to_string())?;
                }
            }
            Action::Stop => {
                if let Some(scan) = &mut self.scan {
                    scan.stopped = true;
                    scan.progress.stop.store(true, Relaxed);
                }
            }
            Action::Item {
                parent,
                slot,
                name,
                bytes,
                files,
                delete,
            } => {
                let scan = self.scan.as_ref().unwrap();
                let path = scan.progress.target(&scan.root, parent, slot)?;
                let info = items::action("details", &path, "")?;
                let item = Item {
                    parent,
                    slot,
                    name,
                    bytes,
                    files,
                    info,
                };
                self.dialog = Some(if delete && item.protection().is_none() {
                    Dialog::Confirm(item)
                } else {
                    Dialog::Menu(
                        item,
                        ctx.pointer_interact_pos()
                            .unwrap_or(ctx.screen_rect().center()),
                    )
                });
            }
        }
        Ok(())
    }

    fn recycle(&mut self, ctx: &Context, targets: Vec<(usize, usize)>, label: String) {
        let scan = self.scan.as_ref().unwrap();
        let root = scan.root.clone();
        let progress = scan.progress.clone();
        self.recycling = Some((label, Instant::now()));
        let tx = self.tx.clone();
        let repaint = ctx.clone();
        self.background(ctx, move || {
            let total = targets.len();
            let mut moved = 0;
            let mut failure = None;
            let mut last = Instant::now();
            for (i, (parent, slot)) in targets.into_iter().enumerate() {
                let result = progress
                    .recycle_target(&root, parent, slot)
                    .and_then(|path| {
                        items::action("recycle", &path, "")
                            .map_err(|e| format!("{}: {e}", path.display()))?;
                        progress.remove(parent, slot);
                        Ok(())
                    });
                match result {
                    Ok(()) => moved += 1,
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
                if last.elapsed() >= Duration::from_millis(100) {
                    let _ = tx.send(Event::Recycling(i + 1, total));
                    repaint.request_repaint();
                    last = Instant::now();
                }
            }
            Event::Recycled(moved, total, failure)
        });
    }

    fn command(&mut self, cmd: dialogs::Command, ctx: &Context) -> Result<(), String> {
        match cmd {
            dialogs::Command::Batch(items) => {
                let label = format!("{} selected items", items.len());
                self.recycle(ctx, items.into_iter().map(|item| item.key).collect(), label);
            }
            dialogs::Command::Apply(filters) => self.tree.cleanup.apply(filters),
            dialogs::Command::Recycle(files) => {
                let label = format!("{} selected files", files.len());
                self.recycle(
                    ctx,
                    files.into_iter().map(|f| (f.parent, f.slot)).collect(),
                    label,
                );
            }
            dialogs::Command::Install(release) => {
                self.dialog = Some(Dialog::Downloading);
                self.background(ctx, move || Event::Downloaded(release.download()));
            }
            dialogs::Command::File(item, action, name) => {
                let scan = self.scan.as_ref().unwrap();
                let (parent, slot) = (item.parent, item.slot);
                if action == "recycle" {
                    self.recycle(ctx, vec![(parent, slot)], item.name);
                } else {
                    let path = scan.progress.target(&scan.root, parent, slot)?;
                    items::action(action, &path, &name)?;
                    if action == "rename" {
                        self.reset(Some(scan.root.clone()));
                    }
                }
            }
        }
        Ok(())
    }
}

impl eframe::App for App {
    fn clear_color(&self, _: &Visuals) -> [f32; 4] {
        [0., 0., 0., 1.]
    }
    fn update(&mut self, ctx: &Context, window: &mut eframe::Frame) {
        while let Ok(event) = self.rx.try_recv() {
            self.event(event, ctx, window);
        }
        if self.dialog.is_none() && self.recycling.is_none() {
            self.dialog = self.release.take().map(Dialog::Update);
        }
        let mut close = ctx.input(|i| i.viewport().close_requested());
        let mut action = None;
        CentralPanel::default()
            .frame(Frame::NONE.fill(Color32::BLACK))
            .show(ctx, |ui| {
                let bounds = ui.max_rect();
                let status = match &self.scan {
                    None => "Idle",
                    Some(s) if s.error.is_some() => "Error",
                    Some(s) if s.stopped => "Stopped",
                    Some(s) if s.worker.is_some() => "Scanning",
                    Some(_) => "Complete",
                };
                close |= chrome::header(ui, status);
                let margin = (bounds.width() * 0.05).max((bounds.width() - 1420.) / 2.);
                let home = self.scan.is_none();
                let rect = Rect::from_min_max(
                    bounds.min + vec2(margin, 70.),
                    bounds.max - vec2(margin, if home { 112. } else { 45. }),
                );
                let footer = if let Some(scan) = &mut self.scan {
                    ui.push_id(self.session, |ui| action = self.tree.show(ui, rect, scan));
                    self.tree.footer()
                } else {
                    if home::show(ui, rect)
                        || ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space))
                    {
                        action = Some(Action::Pick);
                    }
                    String::new()
                };
                if chrome::footer(ui, rect, &footer) && self.dialog.is_none() {
                    self.dialog = Some(Dialog::License(0));
                }
            });
        if close {
            if self.recycling.is_some() {
                self.closing = true;
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            } else {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        if matches!(self.dialog, Some(Dialog::Menu(..) | Dialog::BatchMenu(..)))
            && ctx.input(|i| i.pointer.secondary_pressed())
        {
            self.dialog = None;
        }
        if self.dialog.is_none()
            && let Some(action) = action
        {
            if let Err(e) = self.action(action, ctx, window) {
                self.dialog = Some(Dialog::Message("Blockscope", e));
            }
            ctx.request_repaint();
        }
        if let Some(dialog) = self.dialog.take() {
            let previous = std::mem::discriminant(&dialog);
            let (next, command) = dialog.show(ctx);
            if next.as_ref().map(std::mem::discriminant) != Some(previous) {
                ctx.request_repaint();
            }
            self.dialog = next;
            if let Some(command) = command
                && let Err(e) = self.command(command, ctx)
            {
                self.dialog = Some(Dialog::Message("Blockscope", e));
            }
        }
        if let Some((name, time)) = &self.recycling {
            dialogs::notice(ctx, name, Some(time.elapsed()));
        } else if let Some((message, time)) = &self.toast {
            if time.elapsed() < Duration::from_millis(2200) {
                dialogs::notice(ctx, message, None);
                ctx.request_repaint_after(
                    Duration::from_millis(2200).saturating_sub(time.elapsed()),
                );
            } else {
                self.toast = None;
            }
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Blockscope")
            .with_decorations(false)
            .with_icon(app_icon())
            .with_inner_size([1240., 840.])
            .with_min_inner_size([650., 480.]),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "Blockscope",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
