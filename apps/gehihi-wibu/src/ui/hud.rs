use std::path::Path;
use std::sync::Arc;

use egui::{
    Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Frame, Id,
    Layout, Margin, Order, Pos2, Rect, RichText, Sense, Shadow, Shape, Stroke, Vec2,
};

use crate::session::ui_state::{ConnectionPhase, UiStatusKind, UiStatusTone};
use crate::ui::controller::{NoticeBanner, NoticeKind};
use crate::ui::theme;

const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudAction {
    ToggleSession,
    ToggleMic,
    DismissNotice,
    CycleCorner,
    CycleWindowScale,
    CloseWindow,
}

pub struct HudViewState<'a> {
    pub status_kind: UiStatusKind,
    pub status_tone: UiStatusTone,
    pub connection: ConnectionPhase,
    pub mic_muted: bool,
    pub notice: Option<&'a NoticeBanner>,
    pub window_scale: theme::WindowScalePreset,
    pub show_corner_button: bool,
}

pub fn compact_status_label(kind: UiStatusKind) -> &'static str {
    match kind {
        UiStatusKind::Idle => "Sẵn sàng",
        UiStatusKind::Connecting => "Kết nối...",
        UiStatusKind::Stopping => "Đang dừng",
        UiStatusKind::Reconnecting => "Kết nối lại",
        UiStatusKind::Listening => "Đang nghe",
        UiStatusKind::Muted => "Tắt mic",
        UiStatusKind::Speaking => "Đang nói",
        UiStatusKind::ToolRunning => "Đang xử lý",
        UiStatusKind::Thinking => "Suy nghĩ...",
    }
}

pub fn status_dot_color(tone: UiStatusTone) -> Color32 {
    match tone {
        UiStatusTone::Idle => Color32::from_rgb(0x9C, 0x94, 0x88),
        UiStatusTone::Connecting => Color32::from_rgb(0xD9, 0x77, 0x06),
        UiStatusTone::Listening => Color32::from_rgb(0x05, 0x96, 0x69),
        UiStatusTone::Speaking => Color32::from_rgb(0x25, 0x63, 0xEB),
        UiStatusTone::Busy => Color32::from_rgb(0xB4, 0x53, 0x09),
        UiStatusTone::Muted => Color32::from_rgb(0x78, 0x71, 0x6C),
        UiStatusTone::Stopping => Color32::from_rgb(0x6B, 0x72, 0x80),
    }
}

fn read_font_file_checked(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FONT_BYTES {
        return None;
    }
    std::fs::read(path).ok()
}

fn load_vietnamese_system_font() -> Option<(&'static str, Vec<u8>)> {
    #[cfg(target_os = "windows")]
    {
        let windir = std::env::var_os("WINDIR")
            .unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
        let fonts_dir = Path::new(&windir).join("Fonts");
        let candidates = [
            ("Segoe UI", "segoeui.ttf"),
            ("Arial", "arial.ttf"),
            ("Tahoma", "tahoma.ttf"),
            ("Calibri", "calibri.ttf"),
        ];
        for (label, file_name) in candidates {
            let path = fonts_dir.join(file_name);
            if let Some(bytes) = read_font_file_checked(&path) {
                return Some((label, bytes));
            }
        }
        None
    }

    #[cfg(target_os = "linux")]
    {
        let candidates = [
            ("NotoSans-Regular", "/usr/share/fonts/noto/NotoSans-Regular.ttf"),
            (
                "NotoSans-Regular",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            ),
            ("DejaVuSans", "/usr/share/fonts/TTF/DejaVuSans.ttf"),
            (
                "DejaVuSans",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            ),
            (
                "LiberationSans-Regular",
                "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
            ),
            (
                "LiberationSans-Regular",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            ),
            (
                "AdwaitaSans-Regular",
                "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
            ),
            ("Roboto-Regular", "/usr/share/fonts/TTF/Roboto-Regular.ttf"),
            ("FreeSans", "/usr/share/fonts/gnu-free/FreeSans.ttf"),
        ];
        for (label, path_str) in candidates {
            if let Some(bytes) = read_font_file_checked(Path::new(path_str)) {
                return Some((label, bytes));
            }
        }

        if let Ok(output) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", "sans-serif:lang=vi"])
            .output()
            && output.status.success()
        {
            let matched = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let lower = matched.to_ascii_lowercase();
            if (lower.ends_with(".ttf") || lower.ends_with(".otf"))
                && let Some(bytes) = read_font_file_checked(Path::new(&matched))
            {
                return Some(("fc-match", bytes));
            }
        }
        None
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

pub fn configure_hud_fonts(ctx: &egui::Context) {
    if let Some((label, bytes)) = load_vietnamese_system_font() {
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert(
            "vietnamese_system".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "vietnamese_system".to_owned());
        ctx.set_fonts(fonts);
        tracing::info!(font = label, "Loaded Vietnamese UI font for egui HUD");
    } else {
        tracing::warn!("No Vietnamese system font found; falling back to egui default fonts");
    }

    ctx.style_mut(|style| {
        style.visuals.panel_fill = Color32::TRANSPARENT;
        style.visuals.window_fill = Color32::TRANSPARENT;
        style.visuals.window_shadow = Shadow::NONE;
        style.visuals.popup_shadow = Shadow::NONE;
    });
}

fn paint_play_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width().min(rect.height()) * 0.16);
    let points = vec![
        Pos2::new(r.left() + r.width() * 0.15, r.top()),
        Pos2::new(r.right(), r.center().y),
        Pos2::new(r.left() + r.width() * 0.15, r.bottom()),
    ];
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

fn paint_stop_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width().min(rect.height()) * 0.18);
    painter.rect_filled(r, CornerRadius::same(2), color);
}

fn paint_mic_icon(painter: &egui::Painter, rect: Rect, color: Color32, muted: bool) {
    let side = rect.width().min(rect.height());
    let center = rect.center();
    let stroke_w = (side * 0.13).clamp(1.2, 2.0);
    let stroke = Stroke::new(stroke_w, color);

    // Capsule body
    let cap_w = side * 0.34;
    let cap_h = side * 0.48;
    let cap_rect = Rect::from_center_size(
        Pos2::new(center.x, center.y - side * 0.12),
        Vec2::new(cap_w, cap_h),
    );
    painter.rect_filled(cap_rect, CornerRadius::same(255), color);

    // Stand cradle arc (U-shape)
    let arc_r = side * 0.28;
    let arc_center = Pos2::new(center.x, center.y - side * 0.04);
    let mut arc_pts = Vec::with_capacity(9);
    for i in 0..=8 {
        let angle = std::f32::consts::PI * (i as f32 / 8.0);
        arc_pts.push(Pos2::new(
            arc_center.x + arc_r * angle.cos(),
            arc_center.y + arc_r * angle.sin(),
        ));
    }
    painter.add(Shape::line(arc_pts, stroke));

    // Stem + base
    let stem_top = Pos2::new(center.x, arc_center.y + arc_r);
    let stem_bottom = Pos2::new(center.x, rect.bottom() - side * 0.08);
    painter.line_segment([stem_top, stem_bottom], stroke);
    painter.line_segment(
        [
            Pos2::new(center.x - side * 0.18, stem_bottom.y),
            Pos2::new(center.x + side * 0.18, stem_bottom.y),
        ],
        stroke,
    );

    if muted {
        let pad = side * 0.12;
        painter.line_segment(
            [
                Pos2::new(rect.left() + pad, rect.bottom() - pad),
                Pos2::new(rect.right() - pad, rect.top() + pad),
            ],
            Stroke::new((stroke_w * 1.15).max(1.5), color),
        );
    }
}

fn paint_close_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width().min(rect.height()) * 0.22);
    let stroke = Stroke::new((rect.width().min(rect.height()) * 0.14).clamp(1.3, 2.0), color);
    painter.line_segment([r.left_top(), r.right_bottom()], stroke);
    painter.line_segment([r.right_top(), r.left_bottom()], stroke);
}

fn paint_move_corner_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height());
    let r = rect.shrink(side * 0.14);
    let stroke = Stroke::new((side * 0.12).clamp(1.2, 1.8), color);

    // Outer corner frame
    painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);

    // Diagonal arrow toward top-right corner
    let start = Pos2::new(r.left() + r.width() * 0.28, r.bottom() - r.height() * 0.28);
    let end = Pos2::new(r.right() - r.width() * 0.22, r.top() + r.height() * 0.22);
    painter.line_segment([start, end], stroke);
    painter.line_segment(
        [end, Pos2::new(end.x - r.width() * 0.28, end.y)],
        stroke,
    );
    painter.line_segment(
        [end, Pos2::new(end.x, end.y + r.height() * 0.28)],
        stroke,
    );
}

fn pill_frame(pad_h: i8, pad_v: i8) -> Frame {
    Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(28, 26, 33, 199))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(255, 255, 255, 41),
        ))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(pad_h, pad_v))
}

fn pill_button(
    ui: &mut egui::Ui,
    id_salt: &str,
    desired_size: Vec2,
    enabled: bool,
    draw_content: impl FnOnce(&egui::Painter, Rect, Color32),
    base_color: Color32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        desired_size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );

    let bg = if !enabled {
        Color32::from_rgba_unmultiplied(255, 255, 255, 10)
    } else if resp.is_pointer_button_down_on() {
        Color32::from_rgba_unmultiplied(255, 255, 255, 66)
    } else if resp.hovered() {
        Color32::from_rgba_unmultiplied(255, 255, 255, 41)
    } else {
        Color32::TRANSPARENT
    };

    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(255), bg);
    }

    let ink = if enabled {
        base_color
    } else {
        Color32::from_rgba_unmultiplied(base_color.r(), base_color.g(), base_color.b(), 115)
    };
    draw_content(ui.painter(), rect, ink);

    let _ = id_salt;
    enabled && resp.clicked()
}

fn measure_text_width(ui: &egui::Ui, text: &str, font_size: f32) -> f32 {
    let font_id = egui::FontId::proportional(font_size);
    ui.fonts_mut(|f| {
        f.layout_no_wrap(text.to_owned(), font_id, Color32::WHITE)
            .size()
            .x
    })
}

pub fn draw_hud(ctx: &egui::Context, state: &HudViewState<'_>) -> Vec<HudAction> {
    let mut actions = Vec::new();
    let compact = state.window_scale.is_compact();
    let margin = if compact { 4.0 } else { 8.0 };
    let screen_rect = ctx.content_rect();

    // 1. Top-left status pill
    egui::Area::new(Id::new("hud_top_left"))
        .anchor(Align2::LEFT_TOP, Vec2::new(margin, margin))
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let frame = if compact {
                pill_frame(6, 5)
            } else {
                pill_frame(7, 4)
            };
            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(
                        dot_rect.center(),
                        3.5,
                        status_dot_color(state.status_tone),
                    );
                    if !compact {
                        ui.label(
                            RichText::new(compact_status_label(state.status_kind))
                                .size(11.0)
                                .color(Color32::WHITE),
                        );
                    }
                });
            });
        });

    // 2. Top-right action pill (corner + scale + close)
    egui::Area::new(Id::new("hud_top_right"))
        .anchor(Align2::RIGHT_TOP, Vec2::new(-margin, margin))
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let frame = if compact {
                pill_frame(3, 2)
            } else {
                pill_frame(4, 2)
            };
            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = if compact { 2.0 } else { 3.0 };

                    if state.show_corner_button {
                        if compact {
                            if pill_button(
                                ui,
                                "corner",
                                Vec2::new(21.0, 17.0),
                                true,
                                |painter, rect, ink| {
                                    let icon_rect =
                                        Rect::from_center_size(rect.center(), Vec2::splat(11.0));
                                    paint_move_corner_icon(painter, icon_rect, ink);
                                },
                                Color32::WHITE,
                            ) {
                                actions.push(HudAction::CycleCorner);
                            }
                        } else {
                            let label = "Đổi góc";
                            let text_w = measure_text_width(ui, label, 11.0);
                            let total_w = 12.0 + 11.0 + 3.0 + text_w;
                            if pill_button(
                                ui,
                                "corner",
                                Vec2::new(total_w, 21.0),
                                true,
                                |painter, rect, ink| {
                                    let icon_rect = Rect::from_center_size(
                                        Pos2::new(rect.left() + 6.0 + 5.5, rect.center().y),
                                        Vec2::splat(11.0),
                                    );
                                    paint_move_corner_icon(painter, icon_rect, ink);
                                    painter.text(
                                        Pos2::new(icon_rect.right() + 3.0, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        label,
                                        egui::FontId::proportional(11.0),
                                        ink,
                                    );
                                },
                                Color32::WHITE,
                            ) {
                                actions.push(HudAction::CycleCorner);
                            }
                        }
                    }

                    let scale_label = state.window_scale.label();
                    let scale_font_size = if compact { 10.0 } else { 11.0 };
                    let scale_text_w = measure_text_width(ui, scale_label, scale_font_size);
                    let scale_size = if compact {
                        Vec2::new(scale_text_w + 10.0, 17.0)
                    } else {
                        Vec2::new(scale_text_w + 12.0, 21.0)
                    };
                    if pill_button(
                        ui,
                        "scale",
                        scale_size,
                        true,
                        |painter, rect, ink| {
                            painter.text(
                                rect.center(),
                                Align2::CENTER_CENTER,
                                scale_label,
                                egui::FontId::proportional(scale_font_size),
                                ink,
                            );
                        },
                        Color32::WHITE,
                    ) {
                        actions.push(HudAction::CycleWindowScale);
                    }

                    let close_icon_size = if compact { 11.0 } else { 12.0 };
                    let close_btn_size = if compact {
                        Vec2::new(21.0, 17.0)
                    } else {
                        Vec2::new(24.0, 21.0)
                    };
                    if pill_button(
                        ui,
                        "close",
                        close_btn_size,
                        true,
                        |painter, rect, ink| {
                            let icon_rect = Rect::from_center_size(
                                rect.center(),
                                Vec2::splat(close_icon_size),
                            );
                            paint_close_icon(painter, icon_rect, ink);
                        },
                        Color32::WHITE,
                    ) {
                        actions.push(HudAction::CloseWindow);
                    }
                });
            });
        });

    // 3. Optional notice toast below top bar
    if let Some(notice) = state.notice {
        let (bg, border, ink) = match notice.kind {
            NoticeKind::Warning => (
                Color32::from_rgb(0xFE, 0xF6, 0xE4),
                Color32::from_rgb(0xF2, 0xD0, 0x8B),
                Color32::from_rgb(0x78, 0x35, 0x0F),
            ),
            NoticeKind::Error => (
                Color32::from_rgb(0xFE, 0xF2, 0xF2),
                Color32::from_rgb(0xFE, 0xCA, 0xCA),
                Color32::from_rgb(0x99, 0x1B, 0x1B),
            ),
            NoticeKind::Info => (
                Color32::from_rgb(0xEF, 0xF6, 0xFF),
                Color32::from_rgb(0xBF, 0xDB, 0xFE),
                Color32::from_rgb(0x1E, 0x3A, 0x8A),
            ),
        };
        let top_y = if compact { margin + 27.0 } else { margin + 32.0 };
        let max_w = (screen_rect.width() - margin * 2.0).max(80.0);

        egui::Area::new(Id::new("hud_notice"))
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, top_y))
            .order(Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(max_w);
                Frame::NONE
                    .fill(bg)
                    .stroke(Stroke::new(1.0_f32, border))
                    .corner_radius(CornerRadius::same(9))
                    .inner_margin(if compact {
                        Margin::symmetric(5, 3)
                    } else {
                        Margin::symmetric(8, 5)
                    })
                    .show(ui, |ui| {
                        ui.set_max_width((max_w - if compact { 10.0 } else { 16.0 }).max(40.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (close_rect, close_resp) =
                                ui.allocate_exact_size(Vec2::new(19.0, 15.0), Sense::click());
                            if close_resp.hovered() || close_resp.is_pointer_button_down_on() {
                                ui.painter().rect_filled(
                                    close_rect,
                                    CornerRadius::same(6),
                                    Color32::from_rgba_unmultiplied(0, 0, 0, 15),
                                );
                            }
                            paint_close_icon(
                                ui.painter(),
                                Rect::from_center_size(close_rect.center(), Vec2::splat(11.0)),
                                Color32::from_rgb(0x57, 0x53, 0x4E),
                            );
                            if close_resp.clicked() {
                                actions.push(HudAction::DismissNotice);
                            }

                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&notice.message)
                                            .size(if compact { 9.0 } else { 11.0 })
                                            .color(ink),
                                    )
                                    .wrap(),
                                );
                            });
                        });
                    });
            });
    }

    // 4. Bottom-center control pill (Start/Stop + Mic)
    egui::Area::new(Id::new("hud_bottom_center"))
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -margin))
        .order(Order::Foreground)
        .show(ctx, |ui| {
            pill_frame(6, 3).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let is_stopping = state.connection == ConnectionPhase::Stopping;
                    let is_idle = state.connection == ConnectionPhase::Idle;
                    let primary_enabled = !is_stopping;

                    if compact {
                        if pill_button(
                            ui,
                            "primary",
                            Vec2::new(26.0, 22.0),
                            primary_enabled,
                            |painter, rect, ink| {
                                let icon_rect =
                                    Rect::from_center_size(rect.center(), Vec2::splat(12.0));
                                if is_idle {
                                    paint_play_icon(painter, icon_rect, ink);
                                } else {
                                    paint_stop_icon(painter, icon_rect, ink);
                                }
                            },
                            Color32::WHITE,
                        ) {
                            actions.push(HudAction::ToggleSession);
                        }
                    } else {
                        let primary_label = match state.connection {
                            ConnectionPhase::Idle => "Bắt đầu",
                            ConnectionPhase::Connecting => "Hủy",
                            ConnectionPhase::Stopping => "Đang dừng",
                            ConnectionPhase::Active => "Dừng",
                        };
                        let text_w = measure_text_width(ui, primary_label, 12.0);
                        let total_w = 20.0 + 13.0 + 5.0 + text_w;
                        if pill_button(
                            ui,
                            "primary",
                            Vec2::new(total_w, 26.0),
                            primary_enabled,
                            |painter, rect, ink| {
                                let icon_rect = Rect::from_center_size(
                                    Pos2::new(rect.left() + 10.0 + 6.5, rect.center().y),
                                    Vec2::splat(13.0),
                                );
                                if is_idle {
                                    paint_play_icon(painter, icon_rect, ink);
                                } else {
                                    paint_stop_icon(painter, icon_rect, ink);
                                }
                                painter.text(
                                    Pos2::new(icon_rect.right() + 5.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    primary_label,
                                    egui::FontId::proportional(12.0),
                                    ink,
                                );
                            },
                            Color32::WHITE,
                        ) {
                            actions.push(HudAction::ToggleSession);
                        }
                    }

                    let mic_enabled = !is_stopping;
                    let mic_base_color = if state.mic_muted {
                        Color32::from_rgb(0xFC, 0xA5, 0xA5)
                    } else {
                        Color32::WHITE
                    };

                    if compact {
                        if pill_button(
                            ui,
                            "mic",
                            Vec2::new(26.0, 22.0),
                            mic_enabled,
                            |painter, rect, ink| {
                                let icon_rect =
                                    Rect::from_center_size(rect.center(), Vec2::splat(12.0));
                                paint_mic_icon(painter, icon_rect, ink, state.mic_muted);
                            },
                            mic_base_color,
                        ) {
                            actions.push(HudAction::ToggleMic);
                        }
                    } else {
                        let mic_label = if state.mic_muted { "Tắt mic" } else { "Mic" };
                        let text_w = measure_text_width(ui, mic_label, 12.0);
                        let total_w = 18.0 + 13.0 + 4.0 + text_w;
                        if pill_button(
                            ui,
                            "mic",
                            Vec2::new(total_w, 26.0),
                            mic_enabled,
                            |painter, rect, ink| {
                                let icon_rect = Rect::from_center_size(
                                    Pos2::new(rect.left() + 9.0 + 6.5, rect.center().y),
                                    Vec2::splat(13.0),
                                );
                                paint_mic_icon(painter, icon_rect, ink, state.mic_muted);
                                painter.text(
                                    Pos2::new(icon_rect.right() + 4.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    mic_label,
                                    egui::FontId::proportional(12.0),
                                    ink,
                                );
                            },
                            mic_base_color,
                        ) {
                            actions.push(HudAction::ToggleMic);
                        }
                    }
                });
            });
        });

    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_status_label_covers_all_variants_concisely() {
        let variants = [
            UiStatusKind::Idle,
            UiStatusKind::Connecting,
            UiStatusKind::Stopping,
            UiStatusKind::Reconnecting,
            UiStatusKind::Listening,
            UiStatusKind::Muted,
            UiStatusKind::Speaking,
            UiStatusKind::ToolRunning,
            UiStatusKind::Thinking,
        ];

        for kind in variants {
            let label = compact_status_label(kind);
            assert!(!label.is_empty(), "label for {kind:?} must not be empty");
            assert!(
                label.chars().count() <= 12,
                "label '{label}' for {kind:?} exceeds 12 chars"
            );
        }
    }

    #[test]
    fn draw_hud_renders_cleanly_across_normal_compact_stopping_and_notice_states() {
        let ctx = egui::Context::default();
        configure_hud_fonts(&ctx);

        let notice = NoticeBanner {
            kind: NoticeKind::Warning,
            message: "Thông báo thử nghiệm tiếng Việt".to_string(),
        };

        let cases = [
            (
                theme::WindowScalePreset::OneX,
                ConnectionPhase::Idle,
                false,
                None,
                false,
            ),
            (
                theme::WindowScalePreset::Half,
                ConnectionPhase::Active,
                true,
                None,
                true,
            ),
            (
                theme::WindowScalePreset::OnePointThreeX,
                ConnectionPhase::Stopping,
                false,
                Some(&notice),
                false,
            ),
        ];

        for (scale, connection, mic_muted, notice_opt, show_corner) in cases {
            let (w, h) = scale.window_size_px();
            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(w as f32, h as f32),
                )),
                ..Default::default()
            };

            let state = HudViewState {
                status_kind: UiStatusKind::Listening,
                status_tone: UiStatusTone::Listening,
                connection,
                mic_muted,
                notice: notice_opt,
                window_scale: scale,
                show_corner_button: show_corner,
            };

            let mut actions = Vec::new();
            let output = ctx.run(raw_input, |ctx| {
                actions = draw_hud(ctx, &state);
            });

            assert!(actions.is_empty());
            assert!(
                !output.shapes.is_empty(),
                "draw_hud should emit non-empty shapes for scale {:?}",
                scale
            );
        }
    }
}
