use eframe::egui::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos},
    },
};

const LINE: Color32 = Color32::from_gray(48);
const MUTED: Color32 = Color32::from_gray(161);
const INK: Color32 = Color32::from_gray(237);

pub fn setup(cc: &eframe::CreationContext<'_>, dimensions: Vec2) {
    if let Ok(handle) = cc.window_handle()
        && let RawWindowHandle::Win32(win) = handle.as_raw()
    {
        let hwnd = win.hwnd.get() as _;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // Work in physical coordinates, including negative secondary monitor origins.
        unsafe {
            if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
                let area = info.rcWork;
                let scale = GetDpiForWindow(hwnd) as f32 / 96.;
                let width = area.right - area.left;
                let height = area.bottom - area.top;
                let w = width.min((dimensions.x * scale).round() as i32);
                let h = height.min((dimensions.y * scale).round() as i32);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    area.left + (width - w) / 2,
                    area.top + (height - h) / 2,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        }
    }
    style(&cc.egui_ctx);
}

pub(crate) fn style(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "Geist Pixel".into(),
        FontData::from_static(include_bytes!("../pixel.ttf")).into(),
    );
    fonts
        .families
        .get_mut(&FontFamily::Proportional)
        .unwrap()
        .insert(0, "Geist Pixel".into());
    ctx.set_fonts(fonts);
    ctx.set_visuals(Visuals::dark());
    ctx.style_mut(|s| {
        s.animation_time = 0.1;
        for (ty, size) in [
            (TextStyle::Body, 15.),
            (TextStyle::Button, 15.),
            (TextStyle::Small, 13.),
            (TextStyle::Heading, 24.),
        ] {
            s.text_styles.insert(ty, FontId::proportional(size));
        }
        s.spacing.button_padding = vec2(12., 8.);
        s.spacing.item_spacing = vec2(8., 9.);
        let v = &mut s.visuals;
        v.interact_cursor = Some(CursorIcon::PointingHand);
        v.window_fill = Color32::from_gray(10);
        v.panel_fill = Color32::BLACK;
        v.extreme_bg_color = Color32::BLACK;
        v.window_stroke = Stroke::new(1_f32, LINE);
        v.window_corner_radius = CornerRadius::ZERO;
        v.selection.bg_fill = Color32::from_gray(75);
        v.selection.stroke = Stroke::new(1_f32, Color32::WHITE);
        let w = &mut v.widgets;
        for (state, bg, fg) in [
            (&mut w.noninteractive, 10, 237),
            (&mut w.inactive, 15, 237),
            (&mut w.hovered, 38, 255),
            (&mut w.active, 54, 255),
            (&mut w.open, 30, 255),
        ] {
            state.corner_radius = CornerRadius::ZERO;
            state.bg_stroke = Stroke::new(1_f32, LINE);
            state.bg_fill = Color32::from_gray(bg);
            state.weak_bg_fill = state.bg_fill;
            state.fg_stroke = Stroke::new(1_f32, Color32::from_gray(fg));
            state.expansion = 0.;
        }
    });
}

pub fn logo(p: &Painter, origin: Pos2, size: f32) {
    let k = size / 36.;
    for (x, y, w, h) in crate::LOGO {
        p.rect_filled(
            Rect::from_min_size(
                origin + vec2(x as f32, y as f32) * k,
                vec2(w as f32, h as f32) * k,
            ),
            0.,
            Color32::WHITE,
        );
    }
}

fn resize(ui: &Ui, rect: Rect) {
    use ResizeDirection::*;
    let Some(pos) = ui.ctx().pointer_hover_pos() else {
        return;
    };
    if rect.shrink(5.).contains(pos) {
        return;
    }
    let (direction, cursor) = match (
        pos.x < rect.left() + 7.,
        pos.x > rect.right() - 7.,
        pos.y < rect.top() + 7.,
        pos.y > rect.bottom() - 7.,
    ) {
        (true, _, true, _) => (NorthWest, CursorIcon::ResizeNwSe),
        (_, true, true, _) => (NorthEast, CursorIcon::ResizeNeSw),
        (true, _, _, true) => (SouthWest, CursorIcon::ResizeNeSw),
        (_, true, _, true) => (SouthEast, CursorIcon::ResizeNwSe),
        (true, _, _, _) => (West, CursorIcon::ResizeHorizontal),
        (_, true, _, _) => (East, CursorIcon::ResizeHorizontal),
        (_, _, true, _) => (North, CursorIcon::ResizeVertical),
        _ => (South, CursorIcon::ResizeVertical),
    };
    ui.ctx().set_cursor_icon(cursor);
    if ui.input(|i| i.pointer.primary_pressed()) {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}

pub fn header(ui: &mut Ui, status: &str) -> bool {
    let rect = ui.max_rect();
    let bar = Rect::from_min_size(rect.min, vec2(rect.width(), 50.));
    let p = ui.painter();
    p.rect_filled(bar, 0., Color32::from_gray(10));
    p.hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1_f32, LINE));
    logo(p, bar.min + vec2(18., 13.), 24.);
    let mut format = TextFormat::simple(FontId::proportional(23.), INK);
    format.extra_letter_spacing = -1.;
    let mut title = text::LayoutJob::default();
    title.append("Blockscope", 0., format);
    let galley = p.layout_job(title);
    let pos = bar.left_center() + vec2(54., -galley.size().y / 2.);
    p.text(
        pos + vec2(galley.size().x + 9., galley.size().y / 2. + 4.),
        Align2::LEFT_CENTER,
        concat!("v", env!("CARGO_PKG_VERSION")),
        FontId::proportional(13.),
        MUTED,
    );
    p.galley(pos, galley, INK);
    let status_rect = p.text(
        bar.right_center() - vec2(174., 0.),
        Align2::RIGHT_CENTER,
        status,
        FontId::proportional(15.),
        Color32::WHITE,
    );
    let busy = if status == "Scanning" {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(120));
        ui.input(|i| ((i.time * 5.).cos() * 90. + 165.) as u8)
    } else {
        255
    };
    p.rect_filled(
        Rect::from_center_size(status_rect.left_center() - vec2(14., 0.), Vec2::splat(8.)),
        0.,
        Color32::from_gray(busy),
    );
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or_default());
    let drag = ui.interact(
        Rect::from_min_max(bar.min + vec2(5., 5.), bar.max - vec2(150., 0.)),
        Id::new("drag"),
        Sense::click_and_drag(),
    );
    if drag.double_clicked() {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    } else if drag.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    let mut close = false;
    for i in 0..3 {
        let r = Rect::from_min_size(
            bar.right_top() - vec2(150. - 50. * i as f32, 0.),
            vec2(50., 49.),
        );
        let response = ui
            .interact(r, Id::new(("control", i)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let color = if response.hovered() {
            p.rect_filled(
                r,
                0.,
                if i == 2 {
                    Color32::WHITE
                } else {
                    Color32::from_gray(37)
                },
            );
            if i == 2 {
                Color32::BLACK
            } else {
                Color32::WHITE
            }
        } else {
            MUTED
        };
        p.vline(r.left(), r.y_range(), Stroke::new(1_f32, LINE));
        let c = r.center();
        let stroke = Stroke::new(1.5_f32, color);
        match i {
            0 => {
                p.hline(c.x - 6. ..=c.x + 6., c.y + 4., stroke);
            }
            1 => {
                let square = Rect::from_center_size(c, Vec2::splat(12.));
                if maximized {
                    p.rect_stroke(
                        square.shrink(1.).translate(vec2(2., -2.)),
                        0.,
                        stroke,
                        StrokeKind::Middle,
                    );
                    p.rect(
                        square.shrink(1.).translate(vec2(-1., 1.)),
                        0.,
                        Color32::from_gray(10),
                        stroke,
                        StrokeKind::Middle,
                    );
                } else {
                    p.rect_stroke(square, 0., stroke, StrokeKind::Middle);
                }
            }
            _ => {
                for y in [-6., 6.] {
                    p.line_segment([c - vec2(6., y), c + vec2(6., y)], stroke);
                }
            }
        }
        if response.clicked() {
            match i {
                0 => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
                1 => ui
                    .ctx()
                    .send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                _ => close = true,
            }
        }
    }
    if !maximized {
        resize(ui, rect);
    }
    close
}

pub enum FooterAction {
    Notes,
    License,
    Skipped,
}

pub fn footer(
    ui: &Ui,
    body: Rect,
    counts: &str,
    skipped_label: Option<&str>,
    chooser: bool,
) -> Option<FooterAction> {
    let y = body.bottom() + if counts.is_empty() { 30. } else { 22. };
    let mut action = None;
    let r = Rect::from_min_size(pos2(body.right() - 68., y - 12.), vec2(68., 24.));
    if chooser {
        let link = r.translate(vec2(-112., 0.)).with_max_x(r.left() - 14.);
        let notes = ui
            .interact(link, Id::new("release_notes"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().text(
            link.right_center(),
            Align2::RIGHT_CENTER,
            "Release notes",
            FontId::proportional(13.),
            if notes.hovered() || notes.has_focus() {
                INK
            } else {
                MUTED
            },
        );
        if notes.clicked() {
            action = Some(FooterAction::Notes);
        }
    }
    let hover = ui
        .interact(r, Id::new("license"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().text(
        r.right_center(),
        Align2::RIGHT_CENTER,
        "Licenses",
        FontId::proportional(13.),
        if hover.hovered() { INK } else { MUTED },
    );
    let mut end = r.left();
    if hover.clicked() {
        action = Some(FooterAction::License);
    }
    if let Some(label) = skipped_label {
        let link = Rect::from_min_size(pos2(end - 148., y - 12.), vec2(148., 24.));
        end = link.left() - 8.;
        let response = ui
            .interact(link, Id::new("skipped"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().text(
            link.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(14.),
            if response.hovered() { INK } else { MUTED },
        );
        if response.on_hover_text("View skipped items").clicked() {
            action = Some(FooterAction::Skipped);
        }
    }
    ui.painter()
        .with_clip_rect(Rect::from_min_max(
            pos2(body.left(), y - 14.),
            pos2(end, y + 14.),
        ))
        .text(
            pos2(body.left(), y),
            Align2::LEFT_CENTER,
            counts,
            FontId::proportional(14.),
            MUTED,
        );
    action
}
