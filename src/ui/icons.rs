use crate::Tab;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Rounding, Stroke, Vec2};

#[derive(Clone, Copy)]
pub enum QuickTileIcon {
    Downloads,
    Folder,
    Gamepad,
    Diamond,
    ResourceCube,
    Globe,
    Server,
    Info,
}

/// Draws a miniature isometric Minecraft grass-and-dirt block matching the brand icon.
pub fn draw_grass_block(painter: &egui::Painter, rect: Rect) {
    let cx = rect.center().x;
    let cy = rect.center().y;
    let rx = rect.width() * 0.44;
    let ry = rect.height() * 0.23;
    let h = rect.height() * 0.46;

    let top_n = Pos2::new(cx, cy - h * 0.62);
    let top_e = Pos2::new(cx + rx, cy - h * 0.62 + ry);
    let top_s = Pos2::new(cx, cy - h * 0.62 + ry * 2.0);
    let top_w = Pos2::new(cx - rx, cy - h * 0.62 + ry);

    let bot_w = Pos2::new(top_w.x, top_w.y + h);
    let bot_s = Pos2::new(top_s.x, top_s.y + h);
    let bot_e = Pos2::new(top_e.x, top_e.y + h);

    // Top grass face
    painter.add(egui::Shape::convex_polygon(
        vec![top_n, top_e, top_s, top_w],
        Color32::from_rgb(74, 222, 128),
        Stroke::new(0.8_f32, Color32::from_rgb(22, 163, 74)),
    ));

    // Left dirt + green overhang
    painter.add(egui::Shape::convex_polygon(
        vec![top_w, top_s, bot_s, bot_w],
        Color32::from_rgb(138, 92, 54),
        Stroke::NONE,
    ));
    let rim_h = h * 0.30;
    painter.add(egui::Shape::convex_polygon(
        vec![
            top_w,
            top_s,
            Pos2::new(top_s.x, top_s.y + rim_h),
            Pos2::new(top_w.x, top_w.y + rim_h),
        ],
        Color32::from_rgb(34, 197, 94),
        Stroke::NONE,
    ));

    // Right shaded dirt + shaded grass overhang
    painter.add(egui::Shape::convex_polygon(
        vec![top_s, top_e, bot_e, bot_s],
        Color32::from_rgb(104, 67, 38),
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        vec![
            top_s,
            top_e,
            Pos2::new(top_e.x, top_e.y + rim_h),
            Pos2::new(top_s.x, top_s.y + rim_h),
        ],
        Color32::from_rgb(21, 128, 61),
        Stroke::NONE,
    ));
}

/// Draws crisp monochrome outline navigation icons for the left rail tabs.
pub fn draw_nav_icon(painter: &egui::Painter, rect: Rect, tab: Tab, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.36;
    let st = Stroke::new(1.6_f32, color);

    match tab {
        Tab::Home => {
            let roof_top = Pos2::new(c.x, c.y - r);
            let roof_l = Pos2::new(c.x - r, c.y - r * 0.1);
            let roof_r = Pos2::new(c.x + r, c.y - r * 0.1);
            painter.line_segment([roof_l, roof_top], st);
            painter.line_segment([roof_top, roof_r], st);
            let body = Rect::from_min_max(
                Pos2::new(c.x - r * 0.68, c.y - r * 0.1),
                Pos2::new(c.x + r * 0.68, c.y + r * 0.92),
            );
            painter.rect_stroke(body, Rounding::same(1.5), st);
        }
        Tab::Content => {
            // Isometric wireframe cube
            let rx = r * 0.85;
            let ry = r * 0.44;
            let top = Pos2::new(c.x, c.y - r);
            let left_t = Pos2::new(c.x - rx, c.y - r + ry);
            let right_t = Pos2::new(c.x + rx, c.y - r + ry);
            let mid = Pos2::new(c.x, c.y - r + ry * 2.0);
            let left_b = Pos2::new(left_t.x, c.y + r * 0.52);
            let right_b = Pos2::new(right_t.x, c.y + r * 0.52);
            let bot = Pos2::new(c.x, c.y + r);
            painter.line_segment([top, right_t], st);
            painter.line_segment([right_t, mid], st);
            painter.line_segment([mid, left_t], st);
            painter.line_segment([left_t, top], st);
            painter.line_segment([left_t, left_b], st);
            painter.line_segment([left_b, bot], st);
            painter.line_segment([bot, right_b], st);
            painter.line_segment([right_b, right_t], st);
            painter.line_segment([mid, bot], st);
        }
        Tab::Worlds => {
            painter.circle_stroke(c, r * 0.92, st);
            painter.line_segment([Pos2::new(c.x - r * 0.9, c.y), Pos2::new(c.x + r * 0.9, c.y)], st);
            painter.line_segment([Pos2::new(c.x, c.y - r * 0.9), Pos2::new(c.x, c.y + r * 0.9)], st);
        }
        Tab::Servers => {
            for dy in [-r * 0.46, r * 0.46] {
                let box_r = Rect::from_center_size(Pos2::new(c.x, c.y + dy), Vec2::new(r * 1.75, r * 0.62));
                painter.rect_stroke(box_r, Rounding::same(2.0), st);
                painter.circle_filled(Pos2::new(box_r.left() + 3.2, box_r.center().y), 1.3, color);
            }
        }
        Tab::Accounts => {
            painter.circle_stroke(Pos2::new(c.x, c.y - r * 0.35), r * 0.40, st);
            let shoulders = Rect::from_min_max(
                Pos2::new(c.x - r * 0.72, c.y + r * 0.22),
                Pos2::new(c.x + r * 0.72, c.y + r * 0.90),
            );
            painter.rect_stroke(shoulders, Rounding::same(3.5), st);
        }
        Tab::Logs => {
            let doc = Rect::from_center_size(c, Vec2::new(r * 1.45, r * 1.75));
            painter.rect_stroke(doc, Rounding::same(2.0), st);
            for dy in [-r * 0.35, 0.0, r * 0.35] {
                painter.line_segment(
                    [Pos2::new(c.x - r * 0.38, c.y + dy), Pos2::new(c.x + r * 0.38, c.y + dy)],
                    Stroke::new(1.3_f32, color),
                );
            }
        }
        Tab::Settings => {
            painter.circle_stroke(c, r * 0.38, st);
            painter.circle_stroke(c, r * 0.80, Stroke::new(2.0_f32, color));
        }
    }
}

/// Draws the crown signature glyph above the author's handle in the sidebar footer.
pub fn draw_crown_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let l = rect.left();
    let r = rect.right();
    let t = rect.top();
    let b = rect.bottom();
    let cx = rect.center().x;
    let pts = vec![
        Pos2::new(l + 1.0, b - 1.5),
        Pos2::new(l + 1.0, t + rect.height() * 0.25),
        Pos2::new(l + rect.width() * 0.30, t + rect.height() * 0.60),
        Pos2::new(cx, t + 1.0),
        Pos2::new(r - rect.width() * 0.30, t + rect.height() * 0.60),
        Pos2::new(r - 1.0, t + rect.height() * 0.25),
        Pos2::new(r - 1.0, b - 1.5),
    ];
    let st = Stroke::new(1.4_f32, color);
    for pair in pts.windows(2) {
        painter.line_segment([pair[0], pair[1]], st);
    }
    painter.line_segment([pts[pts.len() - 1], pts[0]], st);
}

/// Draws a crisp Discord emblem inside `rect`.
pub fn draw_discord_icon(painter: &egui::Painter, rect: Rect, bg: Color32, fg: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.46;
    painter.circle_filled(c, r, bg);
    let body = Rect::from_center_size(c, Vec2::new(r * 1.18, r * 0.84));
    painter.rect_filled(body, Rounding::same(r * 0.35), fg);
    painter.circle_filled(Pos2::new(c.x - r * 0.22, c.y), r * 0.14, bg);
    painter.circle_filled(Pos2::new(c.x + r * 0.22, c.y), r * 0.14, bg);
}

/// Draws a crisp GitHub emblem inside `rect`.
pub fn draw_github_icon(painter: &egui::Painter, rect: Rect, bg: Color32, fg: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.46;
    painter.circle_filled(c, r, bg);
    // Stylized head + ears + torso silhouette
    painter.circle_filled(Pos2::new(c.x, c.y - r * 0.04), r * 0.42, fg);
    painter.circle_filled(Pos2::new(c.x - r * 0.26, c.y - r * 0.34), r * 0.16, fg);
    painter.circle_filled(Pos2::new(c.x + r * 0.26, c.y - r * 0.34), r * 0.16, fg);
    let neck = Rect::from_center_size(Pos2::new(c.x, c.y + r * 0.56), Vec2::new(r * 0.48, r * 0.52));
    painter.rect_filled(neck, Rounding::same(2.0), fg);
}

/// Draws a stylized Creeper face in the target square rect.
pub fn draw_creeper_face(painter: &egui::Painter, rect: Rect, color: Color32) {
    let u = rect.width() / 8.0;
    let uh = rect.height() / 8.0;
    let px = |x: f32, y: f32, w: f32, h: f32| {
        painter.rect_filled(
            Rect::from_min_size(
                Pos2::new(rect.left() + x * u, rect.top() + y * uh),
                Vec2::new(w * u, h * uh),
            ),
            Rounding::ZERO,
            color,
        );
    };
    px(1.0, 1.5, 2.0, 2.0); // left eye
    px(5.0, 1.5, 2.0, 2.0); // right eye
    px(3.0, 3.5, 2.0, 1.5); // nose bridge
    px(2.0, 4.5, 4.0, 2.0); // mouth top
    px(2.0, 6.0, 1.2, 1.5); // left fang
    px(4.8, 6.0, 1.2, 1.5); // right fang
}

/// Draws the bright green play triangle icon.
pub fn draw_play_triangle(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.45;
    let pts = vec![
        Pos2::new(center.x - r * 0.65, center.y - r),
        Pos2::new(center.x + r * 1.05, center.y),
        Pos2::new(center.x - r * 0.65, center.y + r),
    ];
    painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Draws the colorful quick-action tile icon matching the mockup's 2x4 panel.
pub fn draw_tile_icon(painter: &egui::Painter, center: Pos2, size: f32, kind: QuickTileIcon) {
    let r = size * 0.42;
    match kind {
        QuickTileIcon::Downloads => {
            let c = Color32::from_rgb(74, 222, 128);
            let st = Stroke::new(2.0_f32, c);
            painter.line_segment([Pos2::new(center.x, center.y - r), Pos2::new(center.x, center.y + r * 0.35)], st);
            painter.line_segment([Pos2::new(center.x - r * 0.48, center.y - r * 0.05), Pos2::new(center.x, center.y + r * 0.42)], st);
            painter.line_segment([Pos2::new(center.x + r * 0.48, center.y - r * 0.05), Pos2::new(center.x, center.y + r * 0.42)], st);
            painter.line_segment([Pos2::new(center.x - r * 0.78, center.y + r * 0.78), Pos2::new(center.x + r * 0.78, center.y + r * 0.78)], st);
        }
        QuickTileIcon::Folder => {
            let c = Color32::from_rgb(250, 204, 21);
            let st = Stroke::new(2.0_f32, c);
            let body = Rect::from_center_size(Pos2::new(center.x, center.y + r * 0.1), Vec2::new(r * 1.75, r * 1.25));
            painter.rect_stroke(body, Rounding::same(2.5), st);
            let tab = Rect::from_min_size(Pos2::new(body.left(), body.top() - r * 0.28), Vec2::new(r * 0.72, r * 0.30));
            painter.rect_stroke(tab, Rounding::same(1.5), st);
        }
        QuickTileIcon::Gamepad => {
            let c = Color32::from_rgb(74, 222, 128);
            let st = Stroke::new(2.0_f32, c);
            let body = Rect::from_center_size(center, Vec2::new(r * 1.85, r * 1.22));
            painter.rect_stroke(body, Rounding::same(6.0), st);
            painter.line_segment([Pos2::new(center.x - r * 0.45, center.y - r * 0.25), Pos2::new(center.x - r * 0.45, center.y + r * 0.25)], st);
            painter.line_segment([Pos2::new(center.x - r * 0.70, center.y), Pos2::new(center.x - r * 0.20, center.y)], st);
            painter.circle_filled(Pos2::new(center.x + r * 0.48, center.y - r * 0.16), 2.1, c);
            painter.circle_filled(Pos2::new(center.x + r * 0.32, center.y + r * 0.16), 2.1, c);
        }
        QuickTileIcon::Diamond => {
            let fill = Color32::from_rgb(56, 189, 248);
            let light = Color32::from_rgb(186, 230, 253);
            let pts = vec![
                Pos2::new(center.x - r * 0.55, center.y - r * 0.68),
                Pos2::new(center.x + r * 0.55, center.y - r * 0.68),
                Pos2::new(center.x + r * 0.92, center.y - r * 0.15),
                Pos2::new(center.x, center.y + r * 0.85),
                Pos2::new(center.x - r * 0.92, center.y - r * 0.15),
            ];
            painter.add(egui::Shape::convex_polygon(pts, fill, Stroke::new(1.2_f32, light)));
            painter.line_segment([Pos2::new(center.x - r * 0.90, center.y - r * 0.15), Pos2::new(center.x + r * 0.90, center.y - r * 0.15)], Stroke::new(1.2_f32, light));
        }
        QuickTileIcon::ResourceCube => {
            let gold = Color32::from_rgb(250, 204, 21);
            let st = Stroke::new(1.9_f32, gold);
            let rx = r * 0.82;
            let ry = r * 0.40;
            let top = Pos2::new(center.x, center.y - r * 0.88);
            let lt = Pos2::new(center.x - rx, center.y - r * 0.88 + ry);
            let rt = Pos2::new(center.x + rx, center.y - r * 0.88 + ry);
            let mid = Pos2::new(center.x, center.y - r * 0.88 + ry * 2.0);
            let lb = Pos2::new(lt.x, center.y + r * 0.45);
            let rb = Pos2::new(rt.x, center.y + r * 0.45);
            let bot = Pos2::new(center.x, center.y + r * 0.88);
            painter.line_segment([top, rt], st);
            painter.line_segment([rt, mid], st);
            painter.line_segment([mid, lt], st);
            painter.line_segment([lt, top], st);
            painter.line_segment([lt, lb], st);
            painter.line_segment([lb, bot], st);
            painter.line_segment([bot, rb], st);
            painter.line_segment([rb, rt], st);
            painter.line_segment([mid, bot], st);
        }
        QuickTileIcon::Globe => {
            let cyan = Color32::from_rgb(34, 211, 238);
            let st = Stroke::new(1.9_f32, cyan);
            painter.circle_stroke(center, r * 0.88, st);
            painter.line_segment([Pos2::new(center.x - r * 0.88, center.y), Pos2::new(center.x + r * 0.88, center.y)], st);
            painter.line_segment([Pos2::new(center.x, center.y - r * 0.88), Pos2::new(center.x, center.y + r * 0.88)], st);
        }
        QuickTileIcon::Server => {
            let emerald = Color32::from_rgb(52, 211, 153);
            let st = Stroke::new(1.9_f32, emerald);
            for dy in [-r * 0.42, r * 0.42] {
                let row = Rect::from_center_size(Pos2::new(center.x, center.y + dy), Vec2::new(r * 1.75, r * 0.56));
                painter.rect_stroke(row, Rounding::same(2.5), st);
                painter.circle_filled(Pos2::new(row.left() + 4.0, row.center().y), 1.8, emerald);
            }
        }
        QuickTileIcon::Info => {
            let green = Color32::from_rgb(74, 222, 128);
            painter.circle_stroke(center, r * 0.88, Stroke::new(2.0_f32, green));
            painter.text(center, Align2::CENTER_CENTER, "i", FontId::proportional(size * 0.50), green);
        }
    }
}
