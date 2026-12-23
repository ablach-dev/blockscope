#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod chrome;
mod dialogs;
mod duplicates;
mod home;
mod items;
mod review;
mod scan;
mod skipped;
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

fn data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Blockscope"))
}

fn preferences() -> Value {
    data_dir()
        .and_then(|dir| std::fs::read(dir.join("preferences.json")).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn dimensions(prefs: &Value) -> Vec2 {
    let dim = |key: &str, default: f32, min: f32| {
        prefs[key]
            .as_f64()
            .map(|x| (x as f32).clamp(min, 16384.))
            .unwrap_or(default)
    };
    vec2(dim("width", 1240., 650.), dim("height", 840., 480.))
}

fn dropped_folder(files: &[DroppedFile]) -> Result<Option<PathBuf>, &'static str> {
    match files {
        [] => Ok(None),
        [file] if file.path.as_ref().is_some_and(|p| p.is_dir()) => Ok(file.path.clone()),
        _ => Err("Drop one folder or drive to start a scan."),
    }
}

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
    Indexed(Option<(usize, usize)>, std::io::Result<()>),
    Checked(Option<update::Release>),
    Downloaded(update::Release, std::io::Result<tempfile::NamedTempFile>),
    Recycling(usize, usize),
    Recycled(usize, usize, Option<String>),
}

struct App {
    dimensions: Vec2,
    maximized: bool,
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
    fn new(cc: &eframe::CreationContext<'_>, prefs: Value) -> Self {
        let dimensions = dimensions(&prefs);
        chrome::setup(cc, dimensions);
        // Establish the centered restore rectangle before maximizing.
        let maximized = prefs["maximized"] == true;
        if maximized {
            cc.egui_ctx
                .send_viewport_cmd(ViewportCommand::Maximized(true));
        }
        let (tx, rx) = mpsc::channel();
        let app = Self {
            dimensions,
            maximized,
            scan: None,
            session: 0,
            tree: tree::Tree::from_preferences(&prefs),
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
        self.tree = tree::Tree::from_preferences(&self.tree.preferences());
        self.scan = path.map(|root| Scan::new(root, self.session));
        self.toast = None;
    }

    fn rescan(&mut self, rename: Option<((usize, usize), String)>) {
        let Some(scan) = &self.scan else { return };
        let next = self.tree.for_rescan(rename);
        self.session += 1;
        self.scan = Some(Scan::new(scan.root.clone(), self.session));
        self.tree = next;
        self.toast = None;
    }

    fn event(&mut self, event: Event, ctx: &Context, window: &eframe::Frame) {
        match event {
            Event::Checked(release) => self.release = release,
            Event::Indexed(folder, result) => {
                self.dialog = None;
                match result {
                    Ok(()) => {
                        let scan = self.scan.as_mut().unwrap();
                        if let Some(key) = folder {
                            self.session += 1;
                            scan.session = self.session;
                            self.tree.after_rescan(key);
                            self.toast =
                                Some(("Folder refreshed · Logical size".into(), Instant::now()));
                        } else {
                            self.tree.change_sizes();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => {
                        self.dialog = Some(Dialog::Message("Scan update failed", e.to_string()))
                    }
                }
            }
            Event::Downloaded(release, result) => {
                self.dialog = match result.and_then(|file| install_update(window, file.path())) {
                    Ok(Some(path)) => match release
                        .verified_install(&path)
                        .and_then(|_guard| Command::new(&path).spawn())
                    {
                        Ok(_) => {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                            None
                        }
                        Err(e) => Some(Dialog::Message(
                            "Update restart blocked",
                            format!("Could not verify or start the installed update: {e}"),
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

    fn update_index(
        &mut self,
        ctx: &Context,
        folder: Option<(usize, usize)>,
    ) -> Result<(), String> {
        let scan = self.scan.as_ref().unwrap();
        if scan.worker.is_some() || scan.stopped || scan.error.is_some() {
            return Err("Finish a full scan first.".into());
        }
        if folder.is_none() && scan.progress.storage_summary().is_some() {
            scan.progress.logical();
            self.tree.change_sizes();
            return Ok(());
        }
        let root = scan.root.clone();
        let index = scan.progress.clone();
        let cancel = Arc::new(Progress::default());
        let worker = cancel.clone();
        let tx = self.tx.clone();
        let repaint = ctx.clone();
        thread::Builder::new()
            .stack_size(32 << 20)
            .spawn(move || {
                let result = match folder {
                    Some((parent, slot)) => index.rescan_folder(&root, parent, slot, &worker),
                    None => index.measure(&root, &worker.stop),
                };
                let _ = tx.send(Event::Indexed(folder, result));
                repaint.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.dialog = Some(Dialog::Working(
            if folder.is_some() {
                "Rescanning folder"
            } else {
                "Measuring size on disk"
            },
            cancel,
        ));
        Ok(())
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
            Action::Copy(items) => {
                items::copy_files(&items)?;
                self.toast = Some((
                    format!(
                        "Copied {} to the clipboard",
                        if items.len() == 1 {
                            "1 item".to_owned()
                        } else {
                            format!("{} items", items.len())
                        }
                    ),
                    Instant::now(),
                ));
            }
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
            Action::Refresh => self.rescan(None),
            Action::Measure => self.update_index(ctx, None)?,
            Action::Rescan(parent, slot) => self.update_index(ctx, Some((parent, slot)))?,
            Action::Back => self.tree.travel(self.scan.as_mut().unwrap(), false),
            Action::Reveal(parent, slot) => {
                self.tree
                    .reveal(self.scan.as_mut().unwrap(), parent, slot)?
            }
            Action::Search | Action::Collapse => unreachable!(),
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
                intent,
            } => {
                use tree::ItemAction;
                let scan = self.scan.as_ref().unwrap();
                let path = scan.progress.target(&scan.root, parent, slot)?;
                let info = items::action("details", &path, "")?;
                let item = Item {
                    rescan: files.is_some()
                        && scan.worker.is_none()
                        && !scan.stopped
                        && self.tree.in_tree(),
                    allocated: !self.tree.cleanup.active
                        && scan.progress.storage_summary().is_some(),
                    parent,
                    slot,
                    name,
                    bytes,
                    files,
                    info,
                };
                self.dialog = Some(match intent {
                    ItemAction::Menu => Dialog::Menu(
                        item,
                        ctx.pointer_interact_pos()
                            .unwrap_or(ctx.screen_rect().center()),
                        !self.tree.in_tree(),
                    ),
                    ItemAction::Properties => Dialog::Properties(item),
                    ItemAction::Rename | ItemAction::Delete if item.protection().is_some() => {
                        return Err(item.protection().unwrap().into());
                    }
                    ItemAction::Delete => Dialog::Confirm(item),
                    ItemAction::Rename => {
                        let name = item.name.clone();
                        Dialog::Rename(item, name)
                    }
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
            if moved > 0 {
                progress.refresh_capacity(&root);
            }
            Event::Recycled(moved, total, failure)
        });
    }

    fn command(&mut self, cmd: dialogs::Command, ctx: &Context) -> Result<(), String> {
        match cmd {
            dialogs::Command::Reveal(parent, slot) => {
                self.tree
                    .reveal(self.scan.as_mut().unwrap(), parent, slot)?
            }
            dialogs::Command::Rescan(parent, slot) => {
                self.update_index(ctx, Some((parent, slot)))?
            }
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
                self.background(ctx, move || {
                    let result = release.download();
                    Event::Downloaded(release, result)
                });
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
                        self.rescan(Some(((parent, slot), name)));
                    }
                }
            }
        }
        Ok(())
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(Dialog::Working(_, cancel)) = &self.dialog {
            cancel.stop.store(true, Relaxed);
        }
        let Some(dir) = data_dir() else { return };
        let mut prefs = self.tree.preferences();
        prefs["width"] = json!(self.dimensions.x);
        prefs["height"] = json!(self.dimensions.y);
        prefs["maximized"] = json!(self.maximized);
        let save = || -> std::io::Result<()> {
            std::fs::create_dir_all(&dir)?;
            let file = tempfile::NamedTempFile::new_in(&dir)?;
            serde_json::to_writer(file.as_file(), &prefs)?;
            file.persist(dir.join("preferences.json"))?;
            Ok(())
        };
        if let Err(e) = save() {
            eprintln!("Cannot save preferences: {e}");
        }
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
        let managing = self.tree.managing_history();
        if !managing && self.dialog.is_none() && self.recycling.is_none() {
            self.dialog = self.release.take().map(Dialog::Update);
        }
        let mut close = ctx.input(|i| i.viewport().close_requested());
        ctx.input(|i| {
            let v = i.viewport();
            if v.minimized == Some(true) {
                return;
            }
            self.maximized = v.maximized.unwrap_or(self.maximized);
            if !self.maximized
                && let Some(rect) = v.inner_rect
                && rect.width() >= 650.
                && rect.height() >= 480.
            {
                self.dimensions = rect.size();
            }
        });
        let mut action = None;
        let interactive = !managing && self.dialog.is_none() && self.recycling.is_none();
        if interactive {
            match ctx.input(|i| dropped_folder(&i.raw.dropped_files)) {
                Ok(Some(path)) => self.reset(Some(path)),
                Err(msg) => self.toast = Some((msg.into(), Instant::now())),
                Ok(None) => {}
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::O)) {
                action = Some(Action::Pick);
            } else if self.scan.is_some() && ctx.input(|i| i.key_pressed(Key::F5)) {
                action = Some(Action::Refresh);
            }
        }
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
                if self.dialog.is_some() || managing {
                    ui.disable();
                }
                let footer = if let Some(scan) = &mut self.scan {
                    ui.push_id(self.session, |ui| {
                        let next = self.tree.show(ui, rect, scan);
                        if action.is_none() {
                            action = next;
                        }
                    });
                    self.tree.footer()
                } else if self.tree.home_history(ui, rect) {
                    String::new()
                } else {
                    if home::show(ui, rect)
                        || (interactive
                            && !ctx.memory(|m| m.has_focus(Id::new("release_notes")))
                            && ctx
                                .input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space)))
                    {
                        action = Some(Action::Pick);
                    }
                    String::new()
                };
                if interactive && ctx.input(|i| !i.raw.hovered_files.is_empty()) {
                    let p = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("folder drop")));
                    p.rect_filled(rect, 0., Color32::from_black_alpha(225));
                    p.rect_stroke(
                        rect,
                        0.,
                        Stroke::new(1_f32, Color32::WHITE),
                        StrokeKind::Inside,
                    );
                    p.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "Drop a folder or drive to scan",
                        FontId::proportional(22.),
                        Color32::WHITE,
                    );
                }
                let footer_action = chrome::footer(
                    ui,
                    rect.with_max_y(if home && self.tree.browsing_history() {
                        bounds.bottom() - 45.
                    } else {
                        rect.bottom()
                    }),
                    &footer,
                    self.tree.skipped_label().as_deref(),
                    home && !self.tree.browsing_history(),
                );
                if interactive && let Some(clicked) = footer_action {
                    self.dialog = match clicked {
                        chrome::FooterAction::Notes => Some(Dialog::Notes),
                        chrome::FooterAction::License => Some(Dialog::License(0)),
                        chrome::FooterAction::Skipped => self.scan.as_ref().map(|scan| {
                            Dialog::Skipped(skipped::Report::new(&scan.progress, &scan.root))
                        }),
                    };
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
        self.tree.history_dialog(ctx);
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

#[cfg(test)]
mod application_tests {
    use super::*;
    #[test]
    fn only_one_directory_can_replace_a_scan() {
        let dir = tempfile::tempdir().unwrap();
        let mut dropped = DroppedFile {
            path: Some(dir.path().to_owned()),
            ..Default::default()
        };
        assert_eq!(dropped_folder(&[]), Ok(None));
        assert_eq!(
            dropped_folder(std::slice::from_ref(&dropped)),
            Ok(dropped.path.clone())
        );
        assert!(dropped_folder(&[dropped.clone(), dropped.clone()]).is_err());
        let file = dir.path().join("example");
        std::fs::write(&file, b"").unwrap();
        dropped.path = Some(file);
        assert!(dropped_folder(&[dropped]).is_err());
        assert!(dropped_folder(&[DroppedFile::default()]).is_err());
    }

    #[test]
    fn preferences_preserve_units_and_do_not_restore_scan_paths() {
        let p = json!({"width":1024,"height":720,"sort_name":true,"ascending":true,"cleanup":{"size":5,"days":20,"gib":true,"kind":"Videos","oldest":true}});
        let saved = tree::Tree::from_preferences(&p).preferences();
        assert_eq!(saved["cleanup"], p["cleanup"]);
        assert_eq!(saved["sort_name"], true);
        assert_eq!(saved["ascending"], true);
        assert_eq!(dimensions(&p), vec2(1024., 720.));
        let bad = json!({"width":-1,"height":100,"cleanup":{"size":u64::MAX,"days":999999,"kind":"unknown","excluded":["D:/files"]}});
        assert_eq!(dimensions(&bad), vec2(650., 480.));
        assert_eq!(
            tree::Tree::from_preferences(&bad).preferences(),
            tree::Tree::default().preferences()
        );
    }
}

fn main() -> eframe::Result {
    let prefs = preferences();
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Blockscope")
            .with_decorations(false)
            .with_icon(app_icon())
            .with_drag_and_drop(true)
            .with_inner_size(dimensions(&prefs))
            .with_min_inner_size([650., 480.]),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "Blockscope",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, prefs)))),
    )
}
