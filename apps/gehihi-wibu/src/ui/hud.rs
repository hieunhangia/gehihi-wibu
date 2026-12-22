use std::path::Path;
use std::sync::Arc;

use egui::{
    Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Frame, Id,
    Layout, Margin, Order, Pos2, Rect, RichText, Sense, Shadow, Shape, Stroke, Vec2,
};

use live_session::ui_state::{ConnectionPhase, UiStatusKind, UiStatusTone};
use crate::ui::controller::{NoticeBanner, NoticeKind};
use crate::ui::theme;

const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;
pub const CLICK_THROUGH_ENV: &str = "GEHIHI_CLICK_THROUGH";

/// Parse `GEHIHI_CLICK_THROUGH` using a custom lookup function.
/// Defaults to `true` when unset, empty, or invalid.
pub fn parse_click_through_with<F>(lookup: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    crate::config::parse_bool_env_or_default(CLICK_THROUGH_ENV, true, lookup)
}

pub fn click_through_from_env() -> bool {
    parse_click_through_with(|k| std::env::var(k).ok())
}

#[derive(Debug, Default)]
pub struct HudOutput {
    pub actions: Vec<HudAction>,
    pub interactive_rects: Vec<Rect>,
    pub drag_handle_rect: Option<Rect>,
}

/// Converts egui logical HUD rects into clamped `(x, y, width, height)` rectangles
/// suitable for `wl_region` input masks.
pub fn compute_input_region_rects(
    rects: &[Rect],
    width: u32,
    height: u32,
    pad: f32,
) -> Vec<(i32, i32, i32, i32)> {
    let max_w = width as i32;
    let max_h = height as i32;
    if max_w <= 0 || max_h <= 0 {
        return Vec::new();
    }
    let safe_pad = if pad.is_finite() { pad.max(0.0) } else { 0.0 };
    let mut out = Vec::with_capacity(rects.len());
    for &r in rects {
        if !r.is_finite() || r.width() <= 0.0 || r.height() <= 0.0 {
            continue;
        }
        let expanded = r.expand(safe_pad);
        let x0 = (expanded.min.x.floor() as i32).clamp(0, max_w);
        let y0 = (expanded.min.y.floor() as i32).clamp(0, max_h);
        let x1 = (expanded.max.x.ceil() as i32).clamp(0, max_w);
        let y1 = (expanded.max.y.ceil() as i32).clamp(0, max_h);
        let rw = x1 - x0;
        let rh = y1 - y0;
        if rw > 0 && rh > 0 {
            out.push((x0, y0, rw, rh));
        }
    }
    out
}

pub fn point_in_interactive_rects(pos: Pos2, rects: &[Rect], pad: f32) -> bool {
    if !pos.is_finite() {
        return false;
    }
    let safe_pad = if pad.is_finite() { pad.max(0.0) } else { 0.0 };
    rects
        .iter()
        .any(|&r| r.is_finite() && r.width() > 0.0 && r.height() > 0.0 && r.expand(safe_pad).contains(pos))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudAction {
    ToggleSession,
    ToggleMic,
    ToggleTextInput,
    CloseTextInput,
    SendText,
    DismissNotice,
    CycleCorner,
    CycleWindowScale,
    CloseWindow,
    ApproveTool(u64),
    DenyTool(u64),
    CancelActiveTools,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudApprovalView<'a> {
    pub request_id: u64,
    pub title: &'a str,
    pub summary: &'a str,
    pub detail: &'a str,
    pub remaining_secs: u64,
}

pub struct HudViewState<'a> {
    pub status_kind: UiStatusKind,
    pub status_tone: UiStatusTone,
    pub tool_status_label: Option<&'a str>,
    pub connection: ConnectionPhase,
    pub mic_muted: bool,
    pub notice: Option<&'a NoticeBanner>,
    pub pending_approval: Option<HudApprovalView<'a>>,
    pub window_scale: theme::WindowScalePreset,
    pub show_corner_button: bool,
    pub text_input_open: bool,
    pub focus_text_input: bool,
    pub ime_preedit_active: bool,
}

pub fn status_pill_label(kind: UiStatusKind, tool_status_label: Option<&str>) -> &str {
    if kind == UiStatusKind::ToolRunning
        && let Some(label) = tool_status_label.map(str::trim).filter(|s| !s.is_empty())
    {
        return label;
    }
    compact_status_label(kind)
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
        UiStatusKind::AwaitingApproval => "Chờ duyệt",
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

fn paint_chat_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height());
    let stroke_w = (side * 0.12).clamp(1.1, 1.8);
    let stroke = Stroke::new(stroke_w, color);

    let bubble = Rect::from_min_max(
        Pos2::new(rect.left() + side * 0.08, rect.top() + side * 0.12),
        Pos2::new(rect.right() - side * 0.08, rect.bottom() - side * 0.28),
    );
    painter.rect_stroke(bubble, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);

    // Small tail at bottom-left of bubble
    let tail_start = Pos2::new(bubble.left() + bubble.width() * 0.22, bubble.bottom());
    let tail_tip = Pos2::new(bubble.left() + bubble.width() * 0.14, rect.bottom() - side * 0.06);
    let tail_end = Pos2::new(bubble.left() + bubble.width() * 0.44, bubble.bottom());
    painter.line_segment([tail_start, tail_tip], stroke);
    painter.line_segment([tail_tip, tail_end], stroke);

    // Two subtle text lines inside bubble
    let y1 = bubble.top() + bubble.height() * 0.36;
    let y2 = bubble.top() + bubble.height() * 0.66;
    painter.line_segment(
        [
            Pos2::new(bubble.left() + bubble.width() * 0.22, y1),
            Pos2::new(bubble.right() - bubble.width() * 0.22, y1),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(bubble.left() + bubble.width() * 0.22, y2),
            Pos2::new(bubble.right() - bubble.width() * 0.38, y2),
        ],
        stroke,
    );
}

fn paint_send_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.shrink(rect.width().min(rect.height()) * 0.14);
    let tip = Pos2::new(r.right(), r.top() + r.height() * 0.08);
    let tail_top = Pos2::new(r.left(), r.top() + r.height() * 0.44);
    let tail_bottom = Pos2::new(r.left() + r.width() * 0.54, r.bottom());
    let notch = Pos2::new(r.left() + r.width() * 0.46, r.top() + r.height() * 0.54);
    let stroke_w = (rect.width().min(rect.height()) * 0.12).clamp(1.2, 1.8);
    let stroke = Stroke::new(stroke_w, color);

    painter.add(Shape::line(vec![tail_top, tip, tail_bottom, notch, tail_top], stroke));
    painter.line_segment([notch, tip], stroke);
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

pub fn draw_hud(
    ctx: &egui::Context,
    state: &HudViewState<'_>,
    text_draft: &mut String,
) -> HudOutput {
    let mut actions = Vec::new();
    let mut interactive_rects = Vec::with_capacity(5);
    let compact = state.window_scale.is_compact();
    let margin = if compact { 4.0 } else { 8.0 };
    let screen_rect = ctx.content_rect();

    // 1. Top-right action pill (rendered first so top-left knows the safe max width)
    let top_right_resp = egui::Area::new(Id::new("hud_top_right"))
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

    // 2. Top-left status pill (clamped so long tool labels never collide with top-right)
    let max_left_pill_w =
        (screen_rect.width() - top_right_resp.response.rect.width() - margin * 3.0).max(56.0);
    let top_left_resp = egui::Area::new(Id::new("hud_top_left"))
        .anchor(Align2::LEFT_TOP, Vec2::new(margin, margin))
        .order(Order::Foreground)
        .show(ctx, |ui| {
            ui.set_max_width(max_left_pill_w);
            let frame = if compact {
                pill_frame(6, 5)
            } else {
                pill_frame(7, 4)
            };
            frame.show(ui, |ui| {
                let inner_max_w = (max_left_pill_w - if compact { 12.0 } else { 14.0 }).max(24.0);
                ui.set_max_width(inner_max_w);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if matches!(
                        state.status_kind,
                        UiStatusKind::ToolRunning | UiStatusKind::AwaitingApproval
                    ) && pill_button(
                        ui,
                        Vec2::new(if compact { 16.0 } else { 18.0 }, 16.0),
                        true,
                        |painter, rect, ink| {
                            let icon_rect =
                                Rect::from_center_size(rect.center(), Vec2::splat(9.0));
                            paint_stop_icon(painter, icon_rect, ink);
                        },
                        Color32::from_rgb(0xFC, 0xA5, 0xA5),
                    ) {
                        actions.push(HudAction::CancelActiveTools);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                        ui.painter().circle_filled(
                            dot_rect.center(),
                            3.5,
                            status_dot_color(state.status_tone),
                        );
                        if !compact {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(status_pill_label(
                                        state.status_kind,
                                        state.tool_status_label,
                                    ))
                                    .size(11.0)
                                    .color(Color32::WHITE),
                                )
                                .truncate(),
                            );
                        }
                    });
                });
            });
        });
    if !state.show_corner_button && top_left_resp.response.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::Grab);
    }
    let drag_handle_rect = Some(top_left_resp.response.rect);
    interactive_rects.push(top_left_resp.response.rect);
    interactive_rects.push(top_right_resp.response.rect);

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

        let notice_resp = egui::Area::new(Id::new("hud_notice"))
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
        interactive_rects.push(notice_resp.response.rect);
    }

    // 3b. Optional approval gate card for sensitive actions
    if let Some(approval) = state.pending_approval {
        let top_y = if compact { margin + 27.0 } else { margin + 34.0 };
        let card_w = (screen_rect.width() - margin * 2.0).clamp(112.0, 290.0);
        let pad_h: i8 = if compact { 5 } else { 8 };
        let pad_v: i8 = if compact { 4 } else { 7 };

        let approval_resp = egui::Area::new(Id::new("hud_approval_card"))
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, top_y))
            .order(Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(card_w);
                Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(30, 25, 22, 238))
                    .stroke(Stroke::new(1.2_f32, Color32::from_rgb(0xF5, 0x9E, 0x0B)))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(pad_h, pad_v))
                    .show(ui, |ui| {
                        ui.set_max_width((card_w - (pad_h as f32) * 2.0).max(80.0));
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(approval.title)
                                        .size(if compact { 9.5 } else { 11.5 })
                                        .strong()
                                        .color(Color32::from_rgb(0xFD, 0xE6, 0x8A)),
                                )
                                .truncate(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("{}s", approval.remaining_secs))
                                        .size(if compact { 9.0 } else { 10.5 })
                                        .color(Color32::from_rgb(0xFB, 0xBF, 0x24)),
                                );
                            });
                        });
                        if !compact {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(approval.summary)
                                        .size(10.5)
                                        .color(Color32::from_rgb(0xE5, 0xE7, 0xEB)),
                                )
                                .wrap(),
                            );
                        }
                        if !approval.detail.trim().is_empty() {
                            egui::ScrollArea::vertical()
                                .id_salt("hud_approval_detail_scroll")
                                .max_height(if compact { 26.0 } else { 52.0 })
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(approval.detail)
                                                .size(if compact { 8.5 } else { 10.0 })
                                                .color(Color32::from_rgb(0xF3, 0xF4, 0xF6)),
                                        )
                                        .wrap(),
                                    );
                                });
                        }
                        ui.add_space(if compact { 3.0 } else { 5.0 });
                        ui.horizontal(|ui| {
                            let allow_btn = egui::Button::new(
                                RichText::new(if compact { "OK" } else { "Cho phép" })
                                    .size(if compact { 9.5 } else { 11.0 })
                                    .color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x05, 0x96, 0x69))
                            .corner_radius(CornerRadius::same(6));
                            if ui.add(allow_btn).clicked() {
                                actions.push(HudAction::ApproveTool(approval.request_id));
                            }

                            let deny_btn = egui::Button::new(
                                RichText::new(if compact { "Hủy" } else { "Từ chối" })
                                    .size(if compact { 9.5 } else { 11.0 })
                                    .color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0xB9, 0x1C, 0x1C))
                            .corner_radius(CornerRadius::same(6));
                            if ui.add(deny_btn).clicked() {
                                actions.push(HudAction::DenyTool(approval.request_id));
                            }
                        });
                    });
            });
        interactive_rects.push(approval_resp.response.rect);
    }

    // 4. Bottom-center control pill (Start/Stop + Mic)
    let bottom_resp = egui::Area::new(Id::new("hud_bottom_center"))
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
                    // Text-input toggle button next to Mic
                    let chat_btn_size = if compact {
                        Vec2::new(26.0, 22.0)
                    } else {
                        Vec2::new(28.0, 26.0)
                    };
                    let chat_icon_color = if state.text_input_open {
                        Color32::from_rgb(0x93, 0xC5, 0xFD)
                    } else {
                        Color32::WHITE
                    };
                    let (chat_rect, chat_resp) =
                        ui.allocate_exact_size(chat_btn_size, Sense::click());
                    let chat_bg = if state.text_input_open {
                        if chat_resp.is_pointer_button_down_on() {
                            Color32::from_rgba_unmultiplied(147, 197, 253, 88)
                        } else if chat_resp.hovered() {
                            Color32::from_rgba_unmultiplied(147, 197, 253, 72)
                        } else {
                            Color32::from_rgba_unmultiplied(147, 197, 253, 56)
                        }
                    } else if chat_resp.is_pointer_button_down_on() {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 66)
                    } else if chat_resp.hovered() {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 41)
                    } else {
                        Color32::TRANSPARENT
                    };
                    if chat_bg != Color32::TRANSPARENT {
                        ui.painter()
                            .rect_filled(chat_rect, CornerRadius::same(255), chat_bg);
                    }
                    let chat_icon_rect = Rect::from_center_size(
                        chat_rect.center(),
                        Vec2::splat(if compact { 12.0 } else { 14.0 }),
                    );
                    paint_chat_icon(ui.painter(), chat_icon_rect, chat_icon_color);
                    if chat_resp.clicked() {
                        actions.push(HudAction::ToggleTextInput);
                    }
                });
            });
        });
    interactive_rects.push(bottom_resp.response.rect);

    // 5. Optional collapsible multiline text composer above bottom pill
    if state.text_input_open {
        let composer_offset_y = -(bottom_resp.response.rect.height() + margin + 6.0);
        let composer_w = (screen_rect.width() - margin * 2.0).clamp(116.0, 360.0);
        let pad_h: i8 = if compact { 5 } else { 8 };
        let pad_v: i8 = if compact { 4 } else { 6 };
        let inner_w = (composer_w - (pad_h as f32) * 2.0).max(80.0);

        let composer_resp = egui::Area::new(Id::new("hud_text_composer"))
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, composer_offset_y))
            .order(Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(composer_w);
                Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(24, 22, 30, 226))
                    .stroke(Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 62),
                    ))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(pad_h, pad_v))
                    .show(ui, |ui| {
                        // Force dark visuals so Windows Light Mode never renders dark text on dark glass.
                        let mut visuals = egui::Visuals::dark();
                        visuals.override_text_color = Some(Color32::WHITE);
                        visuals.selection.bg_fill = Color32::from_rgb(0x25, 0x63, 0xEB);
                        visuals.text_cursor.stroke = Stroke::new(1.5_f32, Color32::WHITE);
                        ui.style_mut().visuals = visuals;
                        ui.set_width(inner_w);

                        let scroll_out = egui::ScrollArea::vertical()
                            .id_salt("hud_text_scroll")
                            .max_height(if compact { 46.0 } else { 78.0 })
                            .show(ui, |ui| {
                                let edit = egui::TextEdit::multiline(text_draft)
                                    .id(Id::new("hud_text_input"))
                                    .char_limit(4000)
                                    .desired_rows(if compact { 2 } else { 3 })
                                    .desired_width(f32::INFINITY)
                                    .frame(false)
                                    .font(egui::FontId::proportional(if compact {
                                        10.5
                                    } else {
                                        12.5
                                    }))
                                    .text_color(Color32::WHITE)
                                    .hint_text(
                                        RichText::new(if compact {
                                            "Nhập lệnh..."
                                        } else {
                                            "Nhập lệnh cho Gemini..."
                                        })
                                        .color(Color32::from_rgba_unmultiplied(255, 255, 255, 115)),
                                    )
                                    .return_key(Some(egui::KeyboardShortcut::new(
                                        egui::Modifiers::SHIFT,
                                        egui::Key::Enter,
                                    )));
                                ui.add(edit)
                            });

                        let text_resp = scroll_out.inner;
                        if state.focus_text_input {
                            text_resp.request_focus();
                        }

                        let has_ime_event_this_frame = ctx.input(|i| {
                            i.events
                                .iter()
                                .any(|ev| matches!(ev, egui::Event::Ime(_)))
                        });
                        if !state.ime_preedit_active && !has_ime_event_this_frame {
                            if text_resp.has_focus() {
                                let enter_pressed = ctx.input(|i| {
                                    i.events.iter().any(|ev| {
                                        matches!(
                                            ev,
                                            egui::Event::Key {
                                                key: egui::Key::Enter,
                                                pressed: true,
                                                modifiers,
                                                ..
                                            } if !modifiers.shift
                                                && !modifiers.ctrl
                                                && !modifiers.alt
                                                && !modifiers.command
                                        )
                                    })
                                });
                                if enter_pressed {
                                    actions.push(HudAction::SendText);
                                }
                            }
                            let escape_pressed = ctx.input(|i| {
                                i.events.iter().any(|ev| {
                                    matches!(
                                        ev,
                                        egui::Event::Key {
                                            key: egui::Key::Escape,
                                            pressed: true,
                                            ..
                                        }
                                    )
                                })
                            });
                            if escape_pressed {
                                actions.push(HudAction::CloseTextInput);
                            }
                        }

                        ui.add_space(if compact { 2.0 } else { 4.0 });
                        let can_send = !text_draft.trim().is_empty()
                            && state.connection != ConnectionPhase::Stopping;

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let send_size = if compact {
                                Vec2::new(24.0, 20.0)
                            } else {
                                Vec2::new(26.0, 22.0)
                            };
                            let send_color = if can_send {
                                Color32::from_rgb(0x60, 0xA5, 0xFA)
                            } else {
                                Color32::from_rgba_unmultiplied(255, 255, 255, 115)
                            };
                            if pill_button(
                                ui,
                                send_size,
                                can_send,
                                |painter, rect, ink| {
                                    let icon_rect = Rect::from_center_size(
                                        rect.center(),
                                        Vec2::splat(if compact { 12.0 } else { 13.0 }),
                                    );
                                    paint_send_icon(painter, icon_rect, ink);
                                },
                                send_color,
                            ) {
                                actions.push(HudAction::SendText);
                            }

                            if !compact {
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new("Enter gửi · Shift+Enter xuống dòng")
                                            .size(9.5)
                                            .color(Color32::from_rgba_unmultiplied(
                                                255, 255, 255, 130,
                                            )),
                                    );
                                });
                            }
                        });
                    });
            });
        interactive_rects.push(composer_resp.response.rect);
    }

    HudOutput {
        actions,
        interactive_rects,
        drag_handle_rect,
    }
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
                tool_status_label: None,
                connection,
                mic_muted,
                notice: notice_opt,
                pending_approval: None,
                window_scale: scale,
                show_corner_button: show_corner,
                text_input_open: false,
                focus_text_input: false,
                ime_preedit_active: false,
            };

            let mut draft = String::new();
            let mut hud_output = HudOutput::default();
            let output = ctx.run(raw_input, |ctx| {
                hud_output = draw_hud(ctx, &state, &mut draft);
            });

            assert!(hud_output.actions.is_empty());
            assert_eq!(
                hud_output.interactive_rects.len(),
                if notice_opt.is_some() { 4 } else { 3 }
            );
            assert!(hud_output.drag_handle_rect.is_some());
            assert!(
                !output.shapes.is_empty(),
                "draw_hud should emit non-empty shapes for scale {:?}",
                scale
            );
        }
    }

    #[test]
    fn parse_click_through_defaults_true_and_parses_variants() {
        assert!(parse_click_through_with(|_| None));
        assert!(parse_click_through_with(|_| Some(String::new())));
        assert!(parse_click_through_with(|_| Some("  ".to_string())));
        assert!(parse_click_through_with(|_| Some("invalid".to_string())));
        for v in ["true", "1", "yes", "On"] {
            assert!(parse_click_through_with(|_| Some(v.to_string())));
        }
        for v in ["false", "0", "no", "Off"] {
            assert!(!parse_click_through_with(|_| Some(v.to_string())));
        }
    }

    #[test]
    fn compute_input_region_rects_and_hit_testing_clamp_and_pad() {
        let rects = vec![
            Rect::from_min_max(Pos2::new(-5.0, 4.0), Pos2::new(40.0, 30.0)),
            Rect::from_min_max(Pos2::new(100.0, 290.0), Pos2::new(270.0, 330.0)),
            Rect::NOTHING,
        ];
        let clamped = compute_input_region_rects(&rects, 260, 320, 2.0);
        assert_eq!(clamped, vec![(0, 2, 42, 30), (98, 288, 162, 32)]);

        assert!(point_in_interactive_rects(
            Pos2::new(43.5, 15.0),
            &rects,
            4.0
        ));
        assert!(!point_in_interactive_rects(
            Pos2::new(130.0, 160.0),
            &rects,
            4.0
        ));
        assert!(!point_in_interactive_rects(
            Pos2::new(f32::NAN, 10.0),
            &rects,
            4.0
        ));
    }

    #[test]
    fn draw_hud_composer_rect_does_not_overlap_bottom_pill() {
        let ctx = egui::Context::default();
        configure_hud_fonts(&ctx);

        for scale in [
            theme::WindowScalePreset::Half,
            theme::WindowScalePreset::OneX,
            theme::WindowScalePreset::TwoX,
        ] {
            let (w, h) = scale.window_size_px();
            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(w as f32, h as f32),
                )),
                ..Default::default()
            };
            let state = HudViewState {
                status_kind: UiStatusKind::Idle,
                status_tone: UiStatusTone::Idle,
                tool_status_label: None,
                connection: ConnectionPhase::Idle,
                mic_muted: false,
                notice: None,
                pending_approval: None,
                window_scale: scale,
                show_corner_button: false,
                text_input_open: true,
                focus_text_input: true,
                ime_preedit_active: false,
            };
            let mut draft = "Xin chào".to_string();
            let mut hud_output = HudOutput::default();
            // Run two frames so egui anchors settle from initial (0, 0) sizing pass.
            for _ in 0..2 {
                let frame_input = egui::RawInput {
                    screen_rect: raw_input.screen_rect,
                    ..Default::default()
                };
                let _ = ctx.run(frame_input, |ctx| {
                    hud_output = draw_hud(ctx, &state, &mut draft);
                });
            }
            assert_eq!(hud_output.interactive_rects.len(), 4);
            let bottom_rect = hud_output.interactive_rects[2];
            let composer_rect = hud_output.interactive_rects[3];
            assert!(
                composer_rect.bottom() <= bottom_rect.top(),
                "composer {composer_rect:?} must sit above bottom pill {bottom_rect:?} for scale {scale:?}"
            );
        }
    }

    #[test]
    fn draw_hud_composer_enter_shift_enter_escape_and_ime_guard() {
        let make_state = |focus: bool, ime_preedit: bool| HudViewState {
            status_kind: UiStatusKind::Listening,
            status_tone: UiStatusTone::Listening,
            tool_status_label: None,
            connection: ConnectionPhase::Active,
            mic_muted: false,
            notice: None,
            pending_approval: None,
            window_scale: theme::WindowScalePreset::OneX,
            show_corner_button: false,
            text_input_open: true,
            focus_text_input: focus,
            ime_preedit_active: ime_preedit,
        };
        let screen = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 320.0)));
        let run_frame =
            |ctx: &egui::Context, state: &HudViewState<'_>, draft: &mut String, events: Vec<egui::Event>| {
                let raw_input = egui::RawInput {
                    screen_rect: screen,
                    focused: true,
                    events,
                    ..Default::default()
                };
                let mut hud_output = HudOutput::default();
                let _ = ctx.run(raw_input, |ctx| {
                    hud_output = draw_hud(ctx, state, draft);
                });
                hud_output.actions
            };

        let ctx = egui::Context::default();
        configure_hud_fonts(&ctx);
        let mut draft = "Chào".to_string();
        // Establish focus on the text input
        let _ = run_frame(&ctx, &make_state(true, false), &mut draft, vec![]);

        // Plain Enter -> SendText (without inserting newline)
        let actions = run_frame(
            &ctx,
            &make_state(false, false),
            &mut draft,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: Some(egui::Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(actions, vec![HudAction::SendText]);
        assert!(!draft.contains('\n'));

        // Shift+Enter -> inserts newline, does NOT send
        let actions = run_frame(
            &ctx,
            &make_state(false, false),
            &mut draft,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: Some(egui::Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::SHIFT,
            }],
        );
        assert!(actions.is_empty());
        assert!(draft.contains('\n'));

        // Enter during IME preedit -> must NOT emit SendText
        let actions = run_frame(
            &ctx,
            &make_state(false, true),
            &mut draft,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: Some(egui::Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!actions.contains(&HudAction::SendText));

        // Same-frame IME Commit + Enter -> must NOT emit SendText
        let actions = run_frame(
            &ctx,
            &make_state(false, false),
            &mut draft,
            vec![
                egui::Event::Ime(egui::ImeEvent::Commit("tiếng".to_string())),
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: Some(egui::Key::Enter),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(!actions.contains(&HudAction::SendText));

        // Escape during IME preedit -> must NOT close composer
        let actions = run_frame(
            &ctx,
            &make_state(false, true),
            &mut draft,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!actions.contains(&HudAction::CloseTextInput));

        // Escape outside IME preedit -> CloseTextInput
        let actions = run_frame(
            &ctx,
            &make_state(false, false),
            &mut draft,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(actions, vec![HudAction::CloseTextInput]);
    }

    #[test]
    fn status_pill_label_uses_tool_detail_only_for_tool_running() {
        assert_eq!(
            status_pill_label(
                UiStatusKind::ToolRunning,
                Some("  Đang tra cứu thông tin...  ")
            ),
            "Đang tra cứu thông tin..."
        );
        assert_eq!(
            status_pill_label(UiStatusKind::ToolRunning, None),
            "Đang xử lý"
        );
        assert_eq!(
            status_pill_label(UiStatusKind::ToolRunning, Some("   ")),
            "Đang xử lý"
        );
        assert_eq!(
            status_pill_label(UiStatusKind::Listening, Some("Đang tra cứu thông tin...")),
            "Đang nghe"
        );
    }

    #[test]
    fn draw_hud_tool_status_pill_never_overlaps_top_right_pill() {
        let (w, h) = theme::WindowScalePreset::OneX.window_size_px();
        let screen = Some(Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(w as f32, h as f32),
        ));

        for show_corner_button in [false, true] {
            let ctx = egui::Context::default();
            configure_hud_fonts(&ctx);

            let state = HudViewState {
                status_kind: UiStatusKind::ToolRunning,
                status_tone: UiStatusTone::Busy,
                tool_status_label: Some("Đang tra cứu thông tin..."),
                connection: ConnectionPhase::Active,
                mic_muted: false,
                notice: None,
                pending_approval: None,
                window_scale: theme::WindowScalePreset::OneX,
                show_corner_button,
                text_input_open: false,
                focus_text_input: false,
                ime_preedit_active: false,
            };

            let mut draft = String::new();
            let mut hud_output = HudOutput::default();
            for _ in 0..2 {
                let raw_input = egui::RawInput {
                    screen_rect: screen,
                    ..Default::default()
                };
                let _ = ctx.run(raw_input, |ctx| {
                    hud_output = draw_hud(ctx, &state, &mut draft);
                });
            }

            let top_left_rect = hud_output.interactive_rects[0];
            let top_right_rect = hud_output.interactive_rects[1];
            assert!(
                top_left_rect.right() <= top_right_rect.left() + 1.0,
                "top_left {top_left_rect:?} overlaps top_right {top_right_rect:?} (show_corner_button={show_corner_button})"
            );
        }
    }

    #[test]
    fn draw_hud_approval_card_and_kill_switch_register_interactive_rects() {
        let ctx = egui::Context::default();
        configure_hud_fonts(&ctx);
        let state = HudViewState {
            status_kind: UiStatusKind::AwaitingApproval,
            status_tone: UiStatusTone::Connecting,
            tool_status_label: None,
            connection: ConnectionPhase::Active,
            mic_muted: false,
            notice: None,
            pending_approval: Some(HudApprovalView {
                request_id: 42,
                title: "Xác nhận chạy lệnh shell",
                summary: "Lệnh có thể thay đổi hệ thống.",
                detail: "mkdir demo",
                remaining_secs: 18,
            }),
            window_scale: theme::WindowScalePreset::OneX,
            show_corner_button: false,
            text_input_open: false,
            focus_text_input: false,
            ime_preedit_active: false,
        };
        let mut draft = String::new();
        let mut out = HudOutput::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 320.0))),
            ..Default::default()
        };
        let _ = ctx.run(raw_input, |ctx| {
            out = draw_hud(ctx, &state, &mut draft);
        });
        assert!(out.interactive_rects.len() >= 4);
    }
}
