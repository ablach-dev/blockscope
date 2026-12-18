use std::{sync::Arc, time::Duration};

use eframe::egui::{
    self, Color32, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
};

fn motion_enabled() -> bool {
    let mut enabled = 1i32;
    // SPI_GETCLIENTAREAANIMATION writes one Win32 BOOL to pvParam.
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            std::ptr::from_mut(&mut enabled).cast(),
            0,
        );
    }
    enabled != 0
}

// Keep the seed arithmetic in double precision: the fractional part selects the glyph.
fn random(n: usize) -> f64 {
    let x = (n as f64 * 91.17 + 2.14).sin() * 4319.8;
    x - x.floor()
}

const SYMBOLS: [&str; 7] = ["0", "1", ":", "+", ".", "*", "-"];

struct Cell {
    center: Vec2,
    symbol: usize,
    color: Color32,
}

#[derive(Clone)]
struct Matrix {
    size: Vec2,
    cells: Arc<[Cell]>,
}

impl Matrix {
    fn new(size: Vec2, unit: usize) -> Self {
        let mut cells = Vec::new();
        let half = unit as f32 * 0.5;
        for y in (0..size.y.ceil() as usize).step_by(unit) {
            for x in (0..(size.x * 0.5 - half).ceil() as usize).step_by(unit) {
                let i = x * 13 + y * 7;
                cells.push(Cell {
                    center: vec2(x as f32 + half, y as f32 + half),
                    symbol: (random(i + 1) * SYMBOLS.len() as f64) as usize,
                    color: Color32::from_gray(((0.07 + 0.22 * random(i)) * 255.0).round() as u8),
                });
            }
        }
        Self {
            size,
            cells: cells.into(),
        }
    }
}

fn matrix(p: &Painter, rect: Rect, unit: f32) {
    let id = egui::Id::new("home_matrix");
    let cells = p.ctx().data_mut(|data| {
        let matrix =
            data.get_temp_mut_or_insert_with(id, || Matrix::new(rect.size(), unit as usize));
        if matrix.size != rect.size() {
            *matrix = Matrix::new(rect.size(), unit as usize);
        }
        Arc::clone(&matrix.cells)
    });
    let glyphs = SYMBOLS.map(|s| {
        p.layout_no_wrap(
            s.into(),
            FontId::proportional((unit * 0.75).round()),
            Color32::PLACEHOLDER,
        )
    });
    p.extend(cells.iter().map(|cell| {
        let glyph = &glyphs[cell.symbol];
        Shape::galley(
            rect.min + cell.center - glyph.size() * 0.5,
            Arc::clone(glyph),
            cell.color,
        )
    }));
}

fn mark(p: &Painter, center: Pos2, r: f32, kind: usize, color: Color32) {
    match kind {
        0 => p.circle_filled(center, r, color),
        1 => p.rect_filled(
            Rect::from_center_size(center, Vec2::splat(2.0 * r)),
            0,
            color,
        ),
        _ => p.add(Shape::convex_polygon(
            vec![
                center - vec2(0.0, r),
                center + vec2(r, r),
                center + vec2(-r, r),
            ],
            color,
            Stroke::NONE,
        )),
    };
}

fn folder(p: &Painter, rect: Rect, unit: f32, t: f32) {
    let center = pos2(rect.left() + rect.width() * 0.25, rect.center().y);
    for y in 0..14 {
        for x in 0..18 {
            let tab = y < 2 && x < 7 + y;
            let border = y >= 2 && (!(4..12).contains(&y) || !(2..16).contains(&x));
            let plus = ((x == 8 || x == 9) && (5..=10).contains(&y))
                || ((y == 7 || y == 8) && (6..=11).contains(&x));
            if !(tab || border || plus) {
                continue;
            }
            let wave = (t * 2.3 - x as f32 * 0.32 - y as f32 * 0.23).sin();
            let kind = if wave > 0.68 && random(x + 19 * y) > 0.45 {
                1
            } else if wave < -0.7 && random(x + 19 * y) < 0.34 {
                2
            } else {
                0
            };
            let offset = vec2(x as f32 - 8.5, y as f32 - 6.5 + 0.07 * wave);
            mark(
                p,
                center + offset * unit,
                unit * (0.46 + 0.035 * wave),
                kind,
                Color32::WHITE,
            );
        }
    }
}

fn rain(p: &Painter, rect: Rect, t: f32) {
    let columns = (rect.width() / 66.0).round().max(10.0) as usize;
    let step = rect.width() * 0.5 / columns as f32;
    let span = rect.height() + step * 3.0;
    let digits = ["0", "1"].map(|s| {
        p.layout_no_wrap(
            s.into(),
            FontId::proportional((step * 0.76).round()),
            Color32::PLACEHOLDER,
        )
    });
    for i in 0..columns {
        let left = rect.center().x + i as f32 * step;
        p.rect_filled(
            Rect::from_min_size(pos2(left.floor(), rect.top()), vec2(1.0, rect.height())),
            0,
            Color32::from_gray(34),
        );
        let travel = t * (32.0 + random(i + 1) as f32 * 52.0);
        let phase = random(i) as f32;
        for j in 0..4 {
            let id = i * 4 + j;
            let y = (span * (phase + j as f32 * 0.25) + travel) % span - step;
            if y < -step * 0.5 || y > rect.height() + step * 0.5 {
                continue;
            }
            let center = pos2(left + step * 0.5, rect.top() + y);
            let color = Color32::from_gray(((0.45 + 0.55 * random(id + 21)) * 255.0).round() as u8);
            if random(id + 401) > 0.66 {
                mark(
                    p,
                    center,
                    step * 0.39,
                    (random(id + 8) * 3.0) as usize,
                    color,
                );
            } else {
                let glyph = &digits[((t * 0.8) as usize + id + i) % 2];
                p.galley(center - glyph.size() * 0.5, Arc::clone(glyph), color);
            }
        }
    }
}

fn intro(p: &Painter, rect: Rect, window_width: f32, hover: f32) {
    let padding = (window_width * 0.04).clamp(24.0, 68.0);
    let size = (window_width * 0.043).clamp(30.0, 66.0);
    let ink = Color32::from_gray(237);
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = rect.width() * 0.5 - 2.0 * padding - 1.0;
    job.append(
        "Choose a folder\nor drive.",
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(size),
            extra_letter_spacing: -0.045 * size,
            line_height: Some(1.04 * size),
            color: ink,
            ..Default::default()
        },
    );
    let title = p.layout_job(job);
    let label = p.layout_no_wrap(
        "Select location".into(),
        FontId::proportional(16.0),
        Color32::BLACK,
    );
    let x = rect.center().x + 1.0 + padding;
    let button_size = vec2(
        label.size().x + 36.0 + 28.0 + 18.0,
        label.size().y.max(18.0) + 26.0,
    );
    let button = Rect::from_min_size(
        pos2(x, rect.bottom() - padding - button_size.y),
        button_size,
    );
    let title_top = button.top() - 28.0 - title.size().y;
    let top = title_top - 114.0;
    let fade_end = top + (rect.bottom() - top) * 0.26;
    let mut fade = Mesh::default();
    for (y, color) in [(top, Color32::TRANSPARENT), (fade_end, Color32::BLACK)] {
        fade.colored_vertex(pos2(rect.center().x, y), color);
        fade.colored_vertex(pos2(rect.right(), y), color);
    }
    fade.add_triangle(0, 1, 2);
    fade.add_triangle(2, 1, 3);
    p.add(fade);
    p.rect_filled(
        Rect::from_min_max(pos2(rect.center().x, fade_end), rect.max),
        0,
        Color32::BLACK,
    );
    p.rect_filled(
        Rect::from_min_max(
            pos2(rect.center().x, top),
            pos2(rect.center().x + 1.0, rect.bottom()),
        ),
        0,
        Color32::from_gray(48),
    );
    p.galley(pos2(x, title_top), title, ink);
    p.rect_filled(button, 0, Color32::WHITE);
    p.galley(
        pos2(x + 18.0, button.center().y - label.size().y * 0.5),
        label,
        Color32::BLACK,
    );
    let tip = pos2(button.right() - 20.0 + 5.0 * hover, button.center().y);
    let stroke = Stroke::new(1.7_f32, Color32::BLACK);
    p.line_segment([tip - vec2(15.0, 0.0), tip], stroke);
    p.line(
        vec![tip - vec2(6.0, 6.0), tip, tip + vec2(-6.0, 6.0)],
        stroke,
    );
}

#[derive(Clone, Copy)]
struct Entrance {
    pass: u64,
    start: f64,
}

pub fn show(ui: &mut egui::Ui, rect: Rect) -> bool {
    let id = ui.make_persistent_id("choose_location");
    let response = ui
        .interact(rect, id, egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            "Choose a folder or drive to scan",
        )
    });
    let (now, width) = ui.input(|input| (input.time, input.screen_rect().width()));
    let motion = motion_enabled();
    let ctx = ui.ctx();
    let pass = ctx.cumulative_pass_nr();
    let entrance = ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_insert_with(id, || Entrance { pass, start: now });
        if pass > state.pass + 1 {
            state.start = now;
        }
        state.pass = pass;
        if motion {
            ((now - state.start) / 0.18).min(1.0) as f32
        } else {
            1.0
        }
    });
    let fade = (1.0 - entrance).powi(2);
    let rect = rect.translate(vec2(0.0, 5.0 * fade));
    let field = rect.shrink(1.0);
    let p = ui.painter_at(field);
    let unit = ((field.width() * 0.5).min(field.height()) / 29.0)
        .floor()
        .max(8.0);
    let time = if motion { now as f32 } else { 0.0 };
    let transition = |key, active: bool| {
        if motion {
            ctx.animate_bool_with_time(id.with(key), active, 0.22)
        } else {
            u8::from(active) as f32
        }
    };
    let hover = transition("arrow", response.hovered());
    let border = transition("border", response.hovered() || response.has_focus());
    p.rect_filled(field, 0, Color32::BLACK);
    matrix(&p, field, unit);
    folder(&p, field, unit, time);
    rain(&p, field, time);
    intro(&p, field, width, hover);
    ui.painter().rect_stroke(
        rect,
        0,
        Stroke::new(
            1_f32,
            Color32::from_gray((48.0 + 71.0 * border).round() as u8),
        ),
        StrokeKind::Inside,
    );
    if fade > 0.0 {
        ui.painter()
            .rect_filled(rect, 0, Color32::from_black_alpha((255.0 * fade) as u8));
    }
    if motion {
        ctx.request_repaint_after(Duration::from_millis(30));
    }
    response.clicked()
}
