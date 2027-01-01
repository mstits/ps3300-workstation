use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::f32::consts::PI;

// Vintage Korg PS-3300 Palette
pub const PANEL_BG: Color32 = Color32::from_rgb(28, 30, 34);
pub const MODULE_BG: Color32 = Color32::from_rgb(33, 36, 40);
pub const SILKSCREEN: Color32 = Color32::from_rgb(224, 219, 205);
pub const SILK_DIM: Color32 = Color32::from_rgb(165, 160, 148);
pub const KORG_ORANGE: Color32 = Color32::from_rgb(218, 96, 38);
pub const KORG_GREY_SW: Color32 = Color32::from_rgb(130, 134, 138);
pub const WOOD_DARK: Color32 = Color32::from_rgb(68, 38, 20);
pub const WOOD_LIGHT: Color32 = Color32::from_rgb(96, 56, 30);

/// Draws a vintage Korg silkscreened module box with an inverted cream header bar
pub fn module_box(ui: &mut Ui, title: &str, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(MODULE_BG)
        .stroke(Stroke::new(1.2, SILKSCREEN))
        .corner_radius(2.0)
        .inner_margin(egui::Margin::same(0))
        .show(ui, |ui| {
            let (header_rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
            ui.painter().rect_filled(header_rect, 1.0, SILKSCREEN);
            ui.painter().text(
                header_rect.center(),
                Align2::CENTER_CENTER,
                title,
                FontId::proportional(10.5),
                PANEL_BG,
            );

            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(6, 6))
                .show(ui, add_contents);
        });
}

/// Smooth float-accumulated vertical drag helper (Shift = fine tune, Double-click = reset)
pub fn handle_drag(ui: &mut Ui, response: &egui::Response, value: &mut u8, default_val: u8) -> bool {
    let mut changed = false;
    let drag_id = response.id.with("acc");

    if response.double_clicked() && *value != default_val {
        *value = default_val;
        ui.data_mut(|d| d.insert_temp(drag_id, default_val as f32));
        return true;
    }
    if response.drag_started() {
        ui.data_mut(|d| d.insert_temp(drag_id, *value as f32));
    }
    if response.dragged() {
        let speed = if ui.input(|i| i.modifiers.shift) { 0.12 } else { 0.55 };
        let mut acc = ui.data_mut(|d| d.get_temp::<f32>(drag_id)).unwrap_or(*value as f32);
        acc = (acc - response.drag_delta().y * speed).clamp(0.0, 127.0);
        ui.data_mut(|d| d.insert_temp(drag_id, acc));
        let next = acc.round() as u8;
        if next != *value {
            *value = next;
            changed = true;
        }
    }
    changed
}

/// PS-3300 Skirted Rotary Knob with brushed aluminum cap & stored-preset Ghost Ring pip
pub fn ps_knob(
    ui: &mut Ui,
    label: &str,
    value: &mut u8,
    stored_val: Option<u8>,
    default_val: u8,
    radius: f32,
    bipolar: bool,
) -> bool {
    let width = (radius * 2.7).max(46.0);
    let height = radius * 2.4 + 16.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let changed = handle_drag(ui, &response, value, default_val);

    let painter = ui.painter();
    let center = Pos2::new(rect.center().x, rect.top() + radius + 5.0);
    let start_ang = -1.25 * PI;
    let sweep = 1.5 * PI;

    // Silkscreen perimeter ticks
    for i in 0..=10 {
        let frac = i as f32 / 10.0;
        let ang = start_ang + frac * sweep;
        let dir = Vec2::new(ang.cos(), ang.sin());
        let is_major = i == 0 || i == 10 || (bipolar && i == 5);
        let r_in = radius + 2.5;
        let r_out = radius + if is_major { 6.5 } else { 4.5 };
        painter.line_segment(
            [center + dir * r_in, center + dir * r_out],
            Stroke::new(if is_major { 1.4 } else { 0.9 }, SILKSCREEN),
        );
    }

    // Ghost Ring indicator when live knob differs from stored preset
    if let Some(sv) = stored_val {
        if sv != *value {
            let st = (sv as f32) / 127.0;
            let s_ang = start_ang + st * sweep;
            let s_dir = Vec2::new(s_ang.cos(), s_ang.sin());
            painter.circle_filled(
                center + s_dir * (radius + 4.2),
                2.4,
                Color32::from_rgba_unmultiplied(218, 96, 38, 210),
            );
        }
    }

    // Drop shadow + Black fluted outer skirt
    painter.circle_filled(center + Vec2::new(1.5, 2.5), radius, Color32::from_black_alpha(150));
    painter.circle_filled(center, radius, Color32::from_rgb(20, 21, 24));
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(
            1.2,
            if response.hovered() || response.dragged() {
                KORG_ORANGE
            } else {
                Color32::from_rgb(68, 72, 78)
            },
        ),
    );

    // Brushed silver/aluminum inner cap
    let cap_r = radius * 0.64;
    painter.circle_filled(center, cap_r, Color32::from_rgb(196, 200, 206));
    painter.circle_stroke(center, cap_r * 0.85, Stroke::new(0.7, Color32::from_rgb(225, 228, 232)));
    painter.circle_stroke(center, cap_r, Stroke::new(1.0, Color32::from_rgb(95, 100, 106)));

    // Pointer indicator line across skirt & cap
    let t = (*value as f32) / 127.0;
    let angle = start_ang + t * sweep;
    let dir = Vec2::new(angle.cos(), angle.sin());
    painter.line_segment(
        [center + dir * (cap_r * 0.25), center + dir * (radius - 1.0)],
        Stroke::new(2.2, Color32::from_rgb(25, 26, 28)),
    );
    painter.line_segment(
        [center + dir * cap_r, center + dir * (radius - 0.5)],
        Stroke::new(2.0, SILKSCREEN),
    );

    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 1.0),
        Align2::CENTER_BOTTOM,
        label,
        FontId::proportional(9.5),
        SILKSCREEN,
    );

    let disp = if bipolar {
        format!("{label}: {:+}", (*value as i16) - 64)
    } else {
        format!("{label}: {}", *value)
    };
    response.on_hover_text(format!("{disp}\nShift+Drag: Fine | Double-Click: Reset"));
    changed
}

/// Slotted Screwdriver Microtuning Trimpot (for the 12 Temperament Adjust notes C..B)
pub fn ps_trimpot(ui: &mut Ui, note: &str, value: &mut u8) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(28.0, 34.0), Sense::click_and_drag());
    let changed = handle_drag(ui, &response, value, 64);

    let painter = ui.painter();
    let center = Pos2::new(rect.center().x, rect.top() + 11.0);
    let r = 8.5;

    painter.circle_filled(center, r, Color32::from_rgb(18, 19, 22));
    painter.circle_stroke(center, r, Stroke::new(1.0, SILK_DIM));
    painter.circle_filled(center, r * 0.68, Color32::from_rgb(175, 178, 184));

    let t = (*value as f32) / 127.0;
    let angle = -1.25 * PI + t * 1.5 * PI;
    let dir = Vec2::new(angle.cos(), angle.sin());
    painter.line_segment(
        [center - dir * (r * 0.58), center + dir * (r * 0.58)],
        Stroke::new(1.8, Color32::from_rgb(35, 36, 40)),
    );

    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 1.0),
        Align2::CENTER_BOTTOM,
        note,
        FontId::monospace(9.0),
        if *value == 64 { SILK_DIM } else { KORG_ORANGE },
    );

    response.on_hover_text(format!("Temperament {note}: {:+} (Double-click = 0)", (*value as i16) - 64));
    changed
}

/// Stepped Rotary Selector Switch (Waveforms, Octave Scale)
pub fn ps_selector(ui: &mut Ui, label: &str, value: &mut u8, steps: &[&str]) -> bool {
    let n = steps.len();
    let cur_step = ((*value as usize) * n / 128).min(n - 1);

    let (rect, response) = ui.allocate_exact_size(Vec2::new(56.0, 56.0), Sense::click_and_drag());
    let mut next_step = cur_step;

    if response.clicked() {
        next_step = (cur_step + 1) % n;
    } else if response.dragged() && response.drag_delta().y.abs() > 8.0 {
        if response.drag_delta().y < 0.0 && cur_step + 1 < n {
            next_step = cur_step + 1;
        } else if response.drag_delta().y > 0.0 && cur_step > 0 {
            next_step = cur_step - 1;
        }
    }

    let mut changed = false;
    if next_step != cur_step {
        *value = if n <= 1 { 0 } else { ((next_step * 127) / (n - 1)) as u8 };
        changed = true;
    }

    let painter = ui.painter();
    let center = Pos2::new(rect.center().x, rect.top() + 22.0);
    let r = 14.0;
    let start_ang = -1.15 * PI;
    let sweep = 1.3 * PI;

    for i in 0..n {
        let frac = if n <= 1 { 0.5 } else { i as f32 / (n - 1) as f32 };
        let ang = start_ang + frac * sweep;
        let dir = Vec2::new(ang.cos(), ang.sin());
        let active = i == next_step;
        painter.circle_filled(
            center + dir * (r + 4.5),
            if active { 2.2 } else { 1.3 },
            if active { KORG_ORANGE } else { SILKSCREEN },
        );
    }

    painter.circle_filled(center, r, Color32::from_rgb(22, 24, 28));
    painter.circle_stroke(center, r, Stroke::new(1.2, Color32::from_rgb(90, 94, 100)));

    let frac = if n <= 1 { 0.5 } else { next_step as f32 / (n - 1) as f32 };
    let ang = start_ang + frac * sweep;
    let dir = Vec2::new(ang.cos(), ang.sin());
    painter.line_segment([center - dir * 5.0, center + dir * (r - 1.5)], Stroke::new(3.0, SILKSCREEN));

    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 11.0),
        Align2::CENTER_BOTTOM,
        steps[next_step],
        FontId::monospace(8.5),
        KORG_ORANGE,
    );
    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 1.0),
        Align2::CENTER_BOTTOM,
        label,
        FontId::proportional(9.5),
        SILKSCREEN,
    );

    response.on_hover_text(format!("{label}: {} (Click to step)", steps[next_step]));
    changed
}

/// Vintage Korg Vertical Slide Switch (Orange for ON gates, Grey for Mode/Polarity; Down = ON)
pub fn ps_slide_switch(ui: &mut Ui, label: &str, value: &mut u8, is_orange: bool) -> bool {
    let is_on = *value >= 64;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(36.0, 50.0), Sense::click());
    let mut changed = false;

    if response.clicked() {
        *value = if is_on { 0 } else { 127 };
        changed = true;
    }

    let painter = ui.painter();
    let track = Rect::from_center_size(Pos2::new(rect.center().x, rect.top() + 18.0), Vec2::new(13.0, 26.0));

    painter.rect_filled(track, 2.0, Color32::from_rgb(12, 13, 15));
    painter.rect_stroke(track, 2.0, Stroke::new(1.0, SILK_DIM), egui::StrokeKind::Middle);

    let cap_y = if *value >= 64 {
        track.bottom() - 7.0
    } else {
        track.top() + 7.0
    };
    let cap_rect = Rect::from_center_size(Pos2::new(track.center().x, cap_y), Vec2::new(11.0, 11.0));
    let cap_color = if is_orange { KORG_ORANGE } else { KORG_GREY_SW };
    painter.rect_filled(cap_rect, 1.5, cap_color);

    for dy in [-2.5, 0.0, 2.5] {
        painter.line_segment(
            [
                Pos2::new(cap_rect.left() + 2.0, cap_y + dy),
                Pos2::new(cap_rect.right() - 2.0, cap_y + dy),
            ],
            Stroke::new(0.8, Color32::from_black_alpha(120)),
        );
    }

    if *value >= 64 {
        painter.circle_filled(Pos2::new(track.right() + 4.5, track.center().y), 2.2, KORG_ORANGE);
    }

    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 1.0),
        Align2::CENTER_BOTTOM,
        label,
        FontId::proportional(9.0),
        SILKSCREEN,
    );

    response.on_hover_text(format!("{label}: {}", if *value >= 64 { "ON" } else { "OFF" }));
    changed
}

/// Interactive 1/4-inch Chrome Patch Socket returning screen-space center & interaction Response
pub fn patch_jack(ui: &mut Ui, label: &str, highlighted: bool) -> (Pos2, egui::Response) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(38.0, 34.0), Sense::click_and_drag());
    let painter = ui.painter();
    let c = Pos2::new(rect.center().x, rect.top() + 11.0);

    if highlighted || response.hovered() {
        painter.circle_stroke(c, 11.0, Stroke::new(2.0, KORG_ORANGE));
    }
    painter.circle_filled(c, 9.0, Color32::from_rgb(175, 180, 186));
    painter.circle_stroke(c, 9.0, Stroke::new(1.0, Color32::from_rgb(80, 84, 90)));
    painter.circle_filled(c, 6.5, Color32::from_rgb(210, 214, 220));
    painter.circle_filled(c, 4.2, Color32::from_rgb(10, 10, 12));

    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 1.0),
        Align2::CENTER_BOTTOM,
        label,
        FontId::proportional(7.8),
        if highlighted { KORG_ORANGE } else { SILK_DIM },
    );

    (c, response)
}
