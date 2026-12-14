use std::f32::consts::PI;

use iced::mouse;
use iced::widget::canvas::{
    self, Action, Frame, Geometry, LineCap, LineJoin, Path, Program, Stroke,
};
use iced::{Color, Event, Point, Rectangle, Renderer, Size, Theme, Vector};

use crate::avatar::pack2d::{
    Avatar2DModel, Layer2DRole, Layer2DSpec, LoadedAvatarPack2D, layer_visible_for_pose,
};
use crate::avatar::state::AvatarPose;
use crate::session::ui_state::UiStatusTone;

const BUILTIN_CANVAS_W: f32 = 260.0;
const BUILTIN_CANVAS_H: f32 = 300.0;
const TORSO_OFFSET_Y: f32 = 48.0;
const NECK_TOP_LOCAL_Y: f32 = -24.0;
const HEAD_BASE_OFFSET_Y: f32 = -10.0;
const HEAD_PITCH_OFFSET_Y: f32 = 8.0;
const CHIN_BOTTOM_LOCAL_Y: f32 = 46.0;

#[cfg(test)]
fn builtin_neck_and_chin_global_y(body_dy: f32, head_pitch: f32) -> (f32, f32) {
    let neck_top_y = body_dy + TORSO_OFFSET_Y + NECK_TOP_LOCAL_Y;
    let chin_bottom_y =
        body_dy + HEAD_BASE_OFFSET_Y - head_pitch * HEAD_PITCH_OFFSET_Y + CHIN_BOTTOM_LOCAL_Y;
    (neck_top_y, chin_bottom_y)
}

pub struct AvatarCanvas<'a, M> {
    pub pose: AvatarPose,
    pub model: &'a Avatar2DModel,
    pub status_tone: UiStatusTone,
    pub on_local_cursor: fn(Point) -> M,
    pub on_drag_start: Option<M>,
}

impl<'a, M: Clone> Program<M> for AvatarCanvas<'a, M> {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    return Some(Action::publish((self.on_local_cursor)(pos)));
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if cursor.is_over(bounds)
                    && let Some(msg) = &self.on_drag_start
                {
                    return Some(Action::publish(msg.clone()));
                }
            }
            _ => {}
        }

        None
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());

        match self.model {
            Avatar2DModel::BuiltinAnime => {
                draw_builtin_anime(&mut frame, bounds.size(), &self.pose, self.status_tone);
            }
            Avatar2DModel::CustomPack(pack) => {
                draw_custom_pack(&mut frame, bounds.size(), pack, &self.pose);
            }
        }

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) && self.on_drag_start.is_some() {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

fn compute_custom_layer_placement(
    bounds: Size,
    canvas_width: f32,
    canvas_height: f32,
    layer_width: u32,
    layer_height: u32,
    spec: &Layer2DSpec,
) -> (f32, Point, Rectangle) {
    let scale = (bounds.width / canvas_width)
        .min(bounds.height / canvas_height)
        .max(0.01);
    let ox = (bounds.width - canvas_width * scale) * 0.5;
    let oy = (bounds.height - canvas_height * scale) * 0.5;
    let pivot = Point::new(
        ox + (canvas_width * spec.anchor[0] + spec.offset[0]) * scale,
        oy + (canvas_height * spec.anchor[1] + spec.offset[1]) * scale,
    );
    let draw_w = (layer_width as f32) * spec.scale * scale;
    let draw_h = (layer_height as f32) * spec.scale * scale;
    let local_rect = Rectangle::new(
        Point::new(-draw_w * spec.anchor[0], -draw_h * spec.anchor[1]),
        Size::new(draw_w, draw_h),
    );
    (scale, pivot, local_rect)
}

fn draw_custom_pack(
    frame: &mut Frame,
    bounds: Size,
    pack: &LoadedAvatarPack2D,
    pose: &AvatarPose,
) {
    for layer in &pack.layers {
        if !layer_visible_for_pose(&layer.spec, pose) {
            continue;
        }

        let spec = &layer.spec;
        let (scale, pivot, local_rect) = compute_custom_layer_placement(
            bounds,
            pack.canvas_width,
            pack.canvas_height,
            layer.width,
            layer.height,
            spec,
        );

        frame.with_save(|frame| {
            frame.translate(Vector::new(pivot.x, pivot.y));

            match spec.role {
                Layer2DRole::Background | Layer2DRole::Effect => {}
                Layer2DRole::Body => {
                    frame.translate(Vector::new(
                        pose.body_sway * 3.0 * scale,
                        (-pose.breath * 3.5 - pose.gesture_shrug * 6.0) * scale,
                    ));
                }
                Layer2DRole::Head
                | Layer2DRole::EyeWhite
                | Layer2DRole::Eyelid
                | Layer2DRole::Eyebrow
                | Layer2DRole::Mouth
                | Layer2DRole::Accessory => {
                    let hx = (pose.head_yaw * 18.0 + pose.body_sway * 4.0) * scale;
                    let hy = (-pose.head_pitch * 14.0 - pose.breath * 3.0) * scale;
                    frame.translate(Vector::new(hx, hy));
                    frame.rotate(pose.head_roll);
                }
                Layer2DRole::Pupil => {
                    let hx = (pose.head_yaw * 18.0 + pose.body_sway * 4.0) * scale;
                    let hy = (-pose.head_pitch * 14.0 - pose.breath * 3.0) * scale;
                    let [rx, ry] = spec.eye_range.unwrap_or([6.0, 4.0]);
                    frame.translate(Vector::new(
                        hx + pose.eye_x * rx * scale,
                        hy - pose.eye_y * ry * scale,
                    ));
                    frame.rotate(pose.head_roll);
                }
                Layer2DRole::BackHair | Layer2DRole::FrontHair => {
                    let hx = (pose.head_yaw * 18.0 + pose.body_sway * 4.0) * scale;
                    let hy = (-pose.head_pitch * 14.0 - pose.breath * 3.0) * scale;
                    let factor = if spec.sway_factor > 0.0 {
                        spec.sway_factor
                    } else {
                        0.5
                    };
                    frame.translate(Vector::new(hx, hy));
                    frame.rotate(
                        pose.head_roll + (-pose.head_roll * 0.35 + pose.body_sway * 0.05) * factor,
                    );
                }
                Layer2DRole::HandWave => {
                    frame.translate(Vector::new(
                        0.0,
                        (1.0 - pose.gesture_wave) * 30.0 * scale,
                    ));
                    frame.rotate((pose.gesture_wave * 4.0 * PI).sin() * 0.35);
                }
            }

            frame.draw_image(local_rect, &layer.handle);
        });
    }
}

fn draw_builtin_anime(
    frame: &mut Frame,
    bounds: Size,
    pose: &AvatarPose,
    status_tone: UiStatusTone,
) {
    let scale = (bounds.width / BUILTIN_CANVAS_W)
        .min(bounds.height / BUILTIN_CANVAS_H)
        .max(0.01);
    let cx = bounds.width * 0.5;
    let cy = bounds.height * 0.50;

    frame.with_save(|frame| {
        frame.translate(Vector::new(cx, cy));
        frame.scale(scale);

        // 1. Subtle ambient glow ring behind shoulders
        let glow_color = match status_tone {
            UiStatusTone::Speaking => Color::from_rgba(0.24, 0.56, 0.98, 0.20),
            UiStatusTone::Listening => Color::from_rgba(0.08, 0.78, 0.56, 0.18),
            UiStatusTone::Busy | UiStatusTone::Connecting => {
                Color::from_rgba(0.95, 0.68, 0.18, 0.18)
            }
            UiStatusTone::Muted | UiStatusTone::Stopping => {
                Color::from_rgba(0.55, 0.55, 0.62, 0.14)
            }
            UiStatusTone::Idle => Color::from_rgba(0.62, 0.52, 0.92, 0.16),
        };
        let glow_radius = 86.0 + pose.breath * 4.0;
        frame.fill(&Path::circle(Point::new(0.0, 8.0), glow_radius), glow_color);
        frame.fill(
            &Path::circle(Point::new(0.0, 8.0), glow_radius * 0.78),
            Color::from_rgba(glow_color.r, glow_color.g, glow_color.b, glow_color.a * 0.7),
        );

        let hair_dark = Color::from_rgb8(0x2B, 0x24, 0x42);
        let hair_mid = Color::from_rgb8(0x3D, 0x34, 0x5E);
        let hair_highlight = Color::from_rgb8(0x7C, 0x6E, 0xAE);
        let outline_ink = Color::from_rgb8(0x2A, 0x20, 0x35);
        let skin_base = Color::from_rgb8(0xFF, 0xEB, 0xDF);
        let skin_shadow = Color::from_rgb8(0xF5, 0xCF, 0xBE);

        let body_dx = pose.body_sway * 2.5;
        let body_dy = -pose.breath * 3.0 - pose.gesture_shrug * 8.0;

        // 2. Back hair (behind shoulders, secondary sway)
        frame.with_save(|frame| {
            let hair_sway = pose.body_sway * 4.5 + pose.head_yaw * 8.0;
            frame.translate(Vector::new(
                body_dx + hair_sway * 0.5,
                body_dy + HEAD_BASE_OFFSET_Y - pose.head_pitch * 4.0,
            ));
            frame.rotate(pose.head_roll * 0.55 + pose.body_sway * 0.03);

            let back_hair = Path::new(|b| {
                b.move_to(Point::new(-52.0, -38.0));
                b.bezier_curve_to(
                    Point::new(-72.0, 10.0),
                    Point::new(-74.0, 76.0),
                    Point::new(-54.0, 116.0),
                );
                b.quadratic_curve_to(Point::new(-26.0, 126.0), Point::new(0.0, 118.0));
                b.quadratic_curve_to(Point::new(26.0, 126.0), Point::new(54.0, 116.0));
                b.bezier_curve_to(
                    Point::new(74.0, 76.0),
                    Point::new(72.0, 10.0),
                    Point::new(52.0, -38.0),
                );
                b.close();
            });
            frame.fill(&back_hair, hair_dark);
            frame.stroke(
                &back_hair,
                Stroke::default().with_color(outline_ink).with_width(2.0),
            );
        });

        // 3. Shoulders & Sailor/Hoodie Collar
        frame.with_save(|frame| {
            frame.translate(Vector::new(body_dx, body_dy + TORSO_OFFSET_Y));

            let torso = Path::new(|b| {
                b.move_to(Point::new(-54.0, 62.0));
                b.bezier_curve_to(
                    Point::new(-50.0, 18.0),
                    Point::new(-33.0, 4.0),
                    Point::new(-16.0, 0.0),
                );
                b.line_to(Point::new(16.0, 0.0));
                b.bezier_curve_to(
                    Point::new(33.0, 4.0),
                    Point::new(50.0, 18.0),
                    Point::new(54.0, 62.0),
                );
                b.close();
            });
            frame.fill(&torso, Color::from_rgb8(0xF8, 0xFA, 0xFC));
            frame.stroke(
                &torso,
                Stroke::default().with_color(outline_ink).with_width(2.2),
            );

            // Sailor collar
            let collar = Path::new(|b| {
                b.move_to(Point::new(-33.0, 4.0));
                b.line_to(Point::new(-14.0, 0.0));
                b.line_to(Point::new(0.0, 24.0));
                b.line_to(Point::new(14.0, 0.0));
                b.line_to(Point::new(33.0, 4.0));
                b.line_to(Point::new(25.0, 32.0));
                b.line_to(Point::new(0.0, 38.0));
                b.line_to(Point::new(-25.0, 32.0));
                b.close();
            });
            frame.fill(&collar, Color::from_rgb8(0x31, 0x3D, 0x6B));
            frame.stroke(
                &collar,
                Stroke::default().with_color(outline_ink).with_width(1.8),
            );

            // Collar trim stripe
            let trim = Path::new(|b| {
                b.move_to(Point::new(-27.0, 10.0));
                b.line_to(Point::new(-22.0, 28.0));
                b.line_to(Point::new(0.0, 33.0));
                b.line_to(Point::new(22.0, 28.0));
                b.line_to(Point::new(27.0, 10.0));
            });
            frame.stroke(
                &trim,
                Stroke::default()
                    .with_color(Color::from_rgb8(0xE2, 0xE8, 0xF0))
                    .with_width(1.6),
            );

            // Lapel ribbon
            let ribbon_color = Color::from_rgb8(0xE1, 0x4D, 0x6C);
            let left_wing = Path::new(|b| {
                b.move_to(Point::new(0.0, 26.0));
                b.line_to(Point::new(-14.0, 20.0));
                b.line_to(Point::new(-11.0, 35.0));
                b.close();
            });
            let right_wing = Path::new(|b| {
                b.move_to(Point::new(0.0, 26.0));
                b.line_to(Point::new(14.0, 20.0));
                b.line_to(Point::new(11.0, 35.0));
                b.close();
            });
            frame.fill(&left_wing, ribbon_color);
            frame.fill(&right_wing, ribbon_color);
            frame.fill(
                &Path::circle(Point::new(0.0, 26.0), 3.8),
                Color::from_rgb8(0xF4, 0x3F, 0x5E),
            );

            // Neck (tucked seamlessly behind chin and anchored into collar)
            let neck = Path::new(|b| {
                b.move_to(Point::new(-10.5, NECK_TOP_LOCAL_Y));
                b.line_to(Point::new(10.5, NECK_TOP_LOCAL_Y));
                b.line_to(Point::new(12.0, 10.0));
                b.quadratic_curve_to(Point::new(0.0, 16.0), Point::new(-12.0, 10.0));
                b.close();
            });
            frame.fill(&neck, skin_base);
            let neck_shadow = Path::new(|b| {
                b.move_to(Point::new(-10.5, NECK_TOP_LOCAL_Y));
                b.line_to(Point::new(10.5, NECK_TOP_LOCAL_Y));
                b.quadratic_curve_to(Point::new(0.0, -3.0), Point::new(-10.5, NECK_TOP_LOCAL_Y));
                b.close();
            });
            frame.fill(&neck_shadow, skin_shadow);
            let neck_stroke = Stroke::default()
                .with_color(outline_ink)
                .with_width(1.8)
                .with_line_cap(LineCap::Round);
            frame.stroke(
                &Path::line(Point::new(-10.5, NECK_TOP_LOCAL_Y), Point::new(-12.0, 8.0)),
                neck_stroke,
            );
            frame.stroke(
                &Path::line(Point::new(10.5, NECK_TOP_LOCAL_Y), Point::new(12.0, 8.0)),
                neck_stroke,
            );
        });

        // 4. Head Group (2.5D parallax + roll)
        let head_tx = body_dx + pose.head_yaw * 13.0;
        let head_ty = body_dy + HEAD_BASE_OFFSET_Y - pose.head_pitch * HEAD_PITCH_OFFSET_Y;

        frame.with_save(|frame| {
            frame.translate(Vector::new(head_tx, head_ty));
            frame.rotate(pose.head_roll);

            // Ears
            for sign in [-1.0_f32, 1.0] {
                let ear = Path::new(|b| {
                    b.move_to(Point::new(sign * 47.0, -2.0));
                    b.bezier_curve_to(
                        Point::new(sign * 58.0, -4.0),
                        Point::new(sign * 58.0, 18.0),
                        Point::new(sign * 45.0, 18.0),
                    );
                    b.close();
                });
                frame.fill(&ear, skin_base);
                frame.stroke(
                    &ear,
                    Stroke::default().with_color(outline_ink).with_width(1.8),
                );
            }

            // Face base (anime chin contour)
            let face = Path::new(|b| {
                b.move_to(Point::new(-47.0, -18.0));
                b.bezier_curve_to(
                    Point::new(-49.0, -56.0),
                    Point::new(49.0, -56.0),
                    Point::new(47.0, -18.0),
                );
                b.bezier_curve_to(
                    Point::new(47.0, 19.0),
                    Point::new(25.0, 42.0),
                    Point::new(0.0, CHIN_BOTTOM_LOCAL_Y),
                );
                b.bezier_curve_to(
                    Point::new(-25.0, 42.0),
                    Point::new(-47.0, 19.0),
                    Point::new(-47.0, -18.0),
                );
                b.close();
            });
            frame.fill(&face, skin_base);
            frame.stroke(
                &face,
                Stroke::default().with_color(outline_ink).with_width(2.0),
            );

            // Cheek blush
            let blush_strength = (0.28
                + pose.emotion_weights.happy * 0.45
                + pose.emotion_weights.excited * 0.50
                + pose.emotion_weights.playful * 0.40
                + pose.emotion_weights.surprised * 0.25)
                .clamp(0.15, 0.78);
            let blush_color = Color::from_rgba(0.98, 0.52, 0.58, blush_strength);
            for sign in [-1.0_f32, 1.0] {
                let cx_b = sign * 29.0 + pose.head_yaw * 4.0;
                let cy_b = 14.0;
                frame.fill(&Path::circle(Point::new(cx_b, cy_b), 8.5), blush_color);
                frame.stroke(
                    &Path::line(
                        Point::new(cx_b - 4.0, cy_b + 1.5),
                        Point::new(cx_b - 1.0, cy_b - 1.5),
                    ),
                    Stroke::default()
                        .with_color(Color::from_rgba(0.92, 0.36, 0.44, blush_strength * 0.8))
                        .with_width(1.2),
                );
                frame.stroke(
                    &Path::line(
                        Point::new(cx_b + 1.0, cy_b + 1.5),
                        Point::new(cx_b + 4.0, cy_b - 1.5),
                    ),
                    Stroke::default()
                        .with_color(Color::from_rgba(0.92, 0.36, 0.44, blush_strength * 0.8))
                        .with_width(1.2),
                );
            }

            // Tiny anime nose dot/tick
            let nose_x = pose.head_yaw * 5.0;
            frame.stroke(
                &Path::line(Point::new(nose_x, 12.0), Point::new(nose_x + 1.5, 14.5)),
                Stroke::default()
                    .with_color(Color::from_rgba(0.55, 0.36, 0.32, 0.55))
                    .with_width(1.4)
                    .with_line_cap(LineCap::Round),
            );

            // Expressive Anime Eyes (Left & Right)
            draw_anime_eyes(frame, pose, outline_ink);

            // Eyebrows
            draw_eyebrows(frame, pose, hair_dark);

            // 5-Vowel & Emotion-Aware Mouth
            draw_mouth(frame, pose, outline_ink);

            // Front Bangs, Side Locks & Ahoge (slight 2.5D parallax)
            frame.with_save(|frame| {
                let bang_dx = pose.head_yaw * 4.0 + pose.body_sway * 1.5;
                frame.translate(Vector::new(bang_dx, 0.0));

                // Top hair crown
                let crown = Path::new(|b| {
                    b.move_to(Point::new(-52.0, -14.0));
                    b.bezier_curve_to(
                        Point::new(-56.0, -72.0),
                        Point::new(56.0, -72.0),
                        Point::new(52.0, -14.0),
                    );
                    // Bangs tips
                    b.line_to(Point::new(38.0, -4.0));
                    b.quadratic_curve_to(Point::new(26.0, -24.0), Point::new(20.0, -4.0));
                    b.quadratic_curve_to(Point::new(10.0, -28.0), Point::new(4.0, -2.0));
                    b.quadratic_curve_to(Point::new(-6.0, -26.0), Point::new(-14.0, -4.0));
                    b.quadratic_curve_to(Point::new(-26.0, -24.0), Point::new(-38.0, -4.0));
                    b.close();
                });
                frame.fill(&crown, hair_mid);
                frame.stroke(
                    &crown,
                    Stroke::default().with_color(outline_ink).with_width(2.0),
                );

                // Hair highlight arc
                let shine = Path::new(|b| {
                    b.move_to(Point::new(-28.0, -34.0));
                    b.quadratic_curve_to(Point::new(0.0, -46.0), Point::new(28.0, -34.0));
                });
                frame.stroke(
                    &shine,
                    Stroke::default()
                        .with_color(Color::from_rgba(hair_highlight.r, hair_highlight.g, hair_highlight.b, 0.65))
                        .with_width(3.0)
                        .with_line_cap(LineCap::Round),
                );

                // Side hair locks
                for sign in [-1.0_f32, 1.0] {
                    let side_lock = Path::new(|b| {
                        b.move_to(Point::new(sign * 42.0, -22.0));
                        b.bezier_curve_to(
                            Point::new(sign * 56.0, 4.0),
                            Point::new(sign * 54.0, 42.0),
                            Point::new(sign * 42.0, 62.0),
                        );
                        b.bezier_curve_to(
                            Point::new(sign * 44.0, 32.0),
                            Point::new(sign * 42.0, 6.0),
                            Point::new(sign * 36.0, -14.0),
                        );
                        b.close();
                    });
                    frame.fill(&side_lock, hair_mid);
                    frame.stroke(
                        &side_lock,
                        Stroke::default().with_color(outline_ink).with_width(1.8),
                    );
                }

                // Bouncy Ahoge
                let ahoge_sway = pose.body_sway * 5.0 - pose.head_roll * 16.0;
                let ahoge = Path::new(|b| {
                    b.move_to(Point::new(0.0, -56.0));
                    b.bezier_curve_to(
                        Point::new(-6.0 + ahoge_sway * 0.4, -76.0),
                        Point::new(14.0 + ahoge_sway, -84.0),
                        Point::new(20.0 + ahoge_sway * 1.2, -68.0),
                    );
                    b.bezier_curve_to(
                        Point::new(10.0 + ahoge_sway * 0.6, -74.0),
                        Point::new(2.0 + ahoge_sway * 0.2, -68.0),
                        Point::new(3.0, -56.0),
                    );
                    b.close();
                });
                frame.fill(&ahoge, hair_mid);
                frame.stroke(
                    &ahoge,
                    Stroke::default().with_color(outline_ink).with_width(1.8),
                );
            });

            // 6. Subtle Anime Emotion FX Badges
            draw_emotion_fx(frame, pose);
        });

        // 5. One-Shot Waving Hand
        if pose.gesture_wave > 0.02 {
            frame.with_save(|frame| {
                let raise = (1.0 - pose.gesture_wave) * 34.0;
                let wave_rot = (pose.gesture_wave * 4.0 * PI).sin() * 0.35;
                frame.translate(Vector::new(66.0, 48.0 + raise));
                frame.rotate(wave_rot);

                let arm = Path::new(|b| {
                    b.move_to(Point::new(-8.0, 32.0));
                    b.line_to(Point::new(-6.0, 0.0));
                    b.line_to(Point::new(6.0, 0.0));
                    b.line_to(Point::new(8.0, 32.0));
                    b.close();
                });
                frame.fill(&arm, skin_base);
                frame.stroke(
                    &arm,
                    Stroke::default().with_color(outline_ink).with_width(1.8),
                );

                // Cute palm & fingers
                frame.fill(&Path::circle(Point::new(0.0, -4.0), 10.5), skin_base);
                frame.stroke(
                    &Path::circle(Point::new(0.0, -4.0), 10.5),
                    Stroke::default().with_color(outline_ink).with_width(1.8),
                );
            });
        }
    });
}

fn draw_anime_eyes(frame: &mut Frame, pose: &AvatarPose, outline_ink: Color) {
    let smile_squint = (pose.emotion_weights.happy + pose.emotion_weights.excited) > 0.65
        && pose.blink < 0.5;
    let surprise_scale = 1.0 + pose.emotion_weights.surprised * 0.16;

    for sign in [-1.0_f32, 1.0] {
        let ex = sign * 21.0 + pose.head_yaw * 4.0;
        let ey = -2.0;

        if smile_squint {
            let arc = Path::new(|b| {
                b.move_to(Point::new(ex - 11.0, ey + 2.0));
                b.quadratic_curve_to(Point::new(ex, ey - 9.0), Point::new(ex + 11.0, ey + 2.0));
            });
            frame.stroke(
                &arc,
                Stroke::default()
                    .with_color(outline_ink)
                    .with_width(3.0)
                    .with_line_cap(LineCap::Round),
            );
            continue;
        }

        let open_factor = (1.0 - pose.blink).clamp(0.0, 1.0);
        if open_factor < 0.12 {
            // Closed blink curve
            let lid = Path::new(|b| {
                b.move_to(Point::new(ex - 11.5, ey + 2.0));
                b.quadratic_curve_to(Point::new(ex, ey + 7.0), Point::new(ex + 11.5, ey + 2.0));
            });
            frame.stroke(
                &lid,
                Stroke::default()
                    .with_color(outline_ink)
                    .with_width(2.8)
                    .with_line_cap(LineCap::Round),
            );
            continue;
        }

        let rx = 11.5;
        let ry = 13.0 * open_factor * surprise_scale;

        // Sclera (eye white)
        let sclera = Path::new(|b| {
            b.move_to(Point::new(ex - rx, ey));
            b.bezier_curve_to(
                Point::new(ex - rx, ey - ry * 1.15),
                Point::new(ex + rx, ey - ry * 1.15),
                Point::new(ex + rx, ey),
            );
            b.bezier_curve_to(
                Point::new(ex + rx, ey + ry * 1.05),
                Point::new(ex - rx, ey + ry * 1.05),
                Point::new(ex - rx, ey),
            );
            b.close();
        });
        frame.fill(&sclera, Color::WHITE);

        // Iris & Pupil shifted by (eye_x, -eye_y)
        let ix = (ex + pose.eye_x * 4.2).clamp(ex - 4.5, ex + 4.5);
        let iy = (ey - pose.eye_y * 3.4).clamp(ey - 3.5, ey + 3.5);
        let iris_r = (8.2_f32).min(ry * 0.92);

        frame.fill(
            &Path::circle(Point::new(ix, iy), iris_r),
            Color::from_rgb8(0x4F, 0x46, 0xE5),
        );
        frame.fill(
            &Path::circle(Point::new(ix, iy + iris_r * 0.12), iris_r * 0.72),
            Color::from_rgb8(0x63, 0x66, 0xF1),
        );
        frame.fill(
            &Path::circle(Point::new(ix, iy), iris_r * 0.45),
            Color::from_rgb8(0x1E, 0x1B, 0x4B),
        );

        // Twin anime catchlights
        frame.fill(
            &Path::circle(Point::new(ix - iris_r * 0.36, iy - iris_r * 0.36), iris_r * 0.28),
            Color::WHITE,
        );
        frame.fill(
            &Path::circle(Point::new(ix + iris_r * 0.32, iy + iris_r * 0.32), iris_r * 0.14),
            Color::WHITE,
        );

        // Upper eyelash
        let upper_lash = Path::new(|b| {
            b.move_to(Point::new(ex - rx - 1.5, ey - ry * 0.05));
            b.bezier_curve_to(
                Point::new(ex - rx * 0.6, ey - ry * 1.25),
                Point::new(ex + rx * 0.6, ey - ry * 1.25),
                Point::new(ex + rx + 1.5, ey - ry * 0.05),
            );
        });
        frame.stroke(
            &upper_lash,
            Stroke::default()
                .with_color(outline_ink)
                .with_width(3.0)
                .with_line_cap(LineCap::Round)
                .with_line_join(LineJoin::Round),
        );
    }
}

fn draw_eyebrows(frame: &mut Frame, pose: &AvatarPose, brow_color: Color) {
    let w = &pose.emotion_weights;
    let surprise_lift = w.surprised * 5.0;
    let focus_drop = w.focused * 2.5;
    let sad_inner = (w.sad + w.concerned) * 4.0;
    let happy_lift = (w.happy + w.playful) * 2.0;

    for sign in [-1.0_f32, 1.0] {
        let bx = sign * 21.0 + pose.head_yaw * 4.0;
        let by = -20.0 - surprise_lift - happy_lift + focus_drop;
        let asym = if sign > 0.0 {
            (w.thinking + w.confused) * 3.5
        } else {
            -(w.thinking + w.confused) * 1.5
        };

        let inner_x = bx - sign * 8.5;
        let outer_x = bx + sign * 9.5;
        let inner_y = by - sad_inner - asym;
        let outer_y = by + sad_inner * 0.5 - asym * 0.4;

        let brow = Path::new(|b| {
            b.move_to(Point::new(inner_x, inner_y));
            b.quadratic_curve_to(
                Point::new(bx, (inner_y + outer_y) * 0.5 - 3.0),
                Point::new(outer_x, outer_y),
            );
        });
        frame.stroke(
            &brow,
            Stroke::default()
                .with_color(brow_color)
                .with_width(2.2)
                .with_line_cap(LineCap::Round),
        );
    }
}

fn draw_mouth(frame: &mut Frame, pose: &AvatarPose, outline_ink: Color) {
    let mx = pose.head_yaw * 5.0;
    let my = 27.0;
    let w = &pose.emotion_weights;

    if pose.mouth_open < 0.06 {
        if w.playful > 0.4 {
            // Cute ':3' cat mouth
            let left = Path::new(|b| {
                b.move_to(Point::new(mx - 8.0, my - 1.0));
                b.quadratic_curve_to(Point::new(mx - 4.0, my + 4.0), Point::new(mx, my));
            });
            let right = Path::new(|b| {
                b.move_to(Point::new(mx, my));
                b.quadratic_curve_to(Point::new(mx + 4.0, my + 4.0), Point::new(mx + 8.0, my - 1.0));
            });
            let stroke = Stroke::default()
                .with_color(outline_ink)
                .with_width(2.0)
                .with_line_cap(LineCap::Round);
            frame.stroke(&left, stroke);
            frame.stroke(&right, stroke);
        } else if w.surprised > 0.45 {
            frame.fill(
                &Path::circle(Point::new(mx, my + 1.0), 3.2),
                Color::from_rgb8(0xB8, 0x4A, 0x5E),
            );
        } else {
            let curve = (w.happy + w.excited) * 4.5 - (w.sad + w.concerned) * 4.0 + 1.5;
            let mouth = Path::new(|b| {
                b.move_to(Point::new(mx - 7.5, my));
                b.quadratic_curve_to(Point::new(mx, my + curve), Point::new(mx + 7.5, my));
            });
            frame.stroke(
                &mouth,
                Stroke::default()
                    .with_color(outline_ink)
                    .with_width(2.0)
                    .with_line_cap(LineCap::Round),
            );
        }
        return;
    }

    // Open speaking mouth morphed by 5-vowel weights
    let open = pose.mouth_open.clamp(0.06, 1.0);
    let roundness = (pose.vowels.ou + pose.vowels.oh).clamp(0.0, 1.0);
    let width_bias = (pose.vowels.ih + pose.vowels.ee).clamp(0.0, 1.0);

    let half_w = (7.5 + width_bias * 4.0 - roundness * 2.8) * (0.7 + 0.3 * open);
    let half_h = (3.5 + open * 8.0 + pose.vowels.aa * 3.0 - width_bias * 2.0).max(2.5);

    let mouth_cavity = Path::new(|b| {
        b.move_to(Point::new(mx - half_w, my));
        b.bezier_curve_to(
            Point::new(mx - half_w, my - half_h),
            Point::new(mx + half_w, my - half_h),
            Point::new(mx + half_w, my),
        );
        b.bezier_curve_to(
            Point::new(mx + half_w, my + half_h * 1.15),
            Point::new(mx - half_w, my + half_h * 1.15),
            Point::new(mx - half_w, my),
        );
        b.close();
    });
    frame.fill(&mouth_cavity, Color::from_rgb8(0x7F, 0x26, 0x3D));

    // Tongue hint
    if half_h > 4.5 {
        let tongue = Path::new(|b| {
            b.move_to(Point::new(mx - half_w * 0.6, my + half_h * 0.35));
            b.quadratic_curve_to(
                Point::new(mx, my - half_h * 0.1),
                Point::new(mx + half_w * 0.6, my + half_h * 0.35),
            );
            b.quadratic_curve_to(
                Point::new(mx, my + half_h * 0.95),
                Point::new(mx - half_w * 0.6, my + half_h * 0.35),
            );
            b.close();
        });
        frame.fill(&tongue, Color::from_rgb8(0xF4, 0x72, 0x86));
    }

    // Subtle upper teeth highlight
    let teeth = Path::new(|b| {
        b.move_to(Point::new(mx - half_w * 0.65, my - half_h * 0.55));
        b.line_to(Point::new(mx + half_w * 0.65, my - half_h * 0.55));
    });
    frame.stroke(
        &teeth,
        Stroke::default()
            .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.85))
            .with_width(1.8)
            .with_line_cap(LineCap::Round),
    );

    frame.stroke(
        &mouth_cavity,
        Stroke::default().with_color(outline_ink).with_width(1.6),
    );
}

fn draw_emotion_fx(frame: &mut Frame, pose: &AvatarPose) {
    let w = &pose.emotion_weights;
    if w.excited > 0.55 || w.happy > 0.55 {
        let sparkle = Color::from_rgb8(0xFB, 0xBF, 0x24);
        draw_four_point_sparkle(frame, Point::new(56.0, -34.0), 6.5, sparkle);
        draw_four_point_sparkle(frame, Point::new(-58.0, -24.0), 4.5, sparkle);
    } else if w.thinking > 0.35 {
        let dot_color = Color::from_rgba(0.55, 0.62, 0.95, 0.85);
        frame.fill(&Path::circle(Point::new(52.0, -38.0), 2.5), dot_color);
        frame.fill(&Path::circle(Point::new(60.0, -48.0), 3.5), dot_color);
        frame.fill(&Path::circle(Point::new(70.0, -60.0), 4.5), dot_color);
    } else if w.concerned > 0.45 {
        let sweat = Path::new(|b| {
            b.move_to(Point::new(42.0, -28.0));
            b.quadratic_curve_to(Point::new(47.0, -18.0), Point::new(42.0, -14.0));
            b.quadratic_curve_to(Point::new(37.0, -18.0), Point::new(42.0, -28.0));
            b.close();
        });
        frame.fill(&sweat, Color::from_rgb8(0x60, 0xA5, 0xFA));
    } else if w.surprised > 0.45 {
        let exclam_color = Color::from_rgb8(0xF5, 0x9E, 0x0B);
        frame.stroke(
            &Path::line(Point::new(56.0, -52.0), Point::new(56.0, -36.0)),
            Stroke::default()
                .with_color(exclam_color)
                .with_width(3.0)
                .with_line_cap(LineCap::Round),
        );
        frame.fill(&Path::circle(Point::new(56.0, -29.0), 2.0), exclam_color);
    } else if w.confused > 0.45 {
        let q_color = Color::from_rgb8(0xA7, 0x8B, 0xFA);
        let q_arc = Path::new(|b| {
            b.move_to(Point::new(52.0, -48.0));
            b.bezier_curve_to(
                Point::new(52.0, -56.0),
                Point::new(64.0, -56.0),
                Point::new(62.0, -45.0),
            );
            b.line_to(Point::new(57.0, -39.0));
        });
        frame.stroke(
            &q_arc,
            Stroke::default()
                .with_color(q_color)
                .with_width(2.5)
                .with_line_cap(LineCap::Round),
        );
        frame.fill(&Path::circle(Point::new(57.0, -33.0), 1.8), q_color);
    } else if w.playful > 0.45 {
        let note_color = Color::from_rgb8(0xF4, 0x72, 0xB6);
        draw_four_point_sparkle(frame, Point::new(56.0, -38.0), 5.5, note_color);
    }
}

fn draw_four_point_sparkle(frame: &mut Frame, center: Point, r: f32, color: Color) {
    let inner = r * 0.28;
    let p = Path::new(|b| {
        b.move_to(Point::new(center.x, center.y - r));
        b.line_to(Point::new(center.x + inner, center.y - inner));
        b.line_to(Point::new(center.x + r, center.y));
        b.line_to(Point::new(center.x + inner, center.y + inner));
        b.line_to(Point::new(center.x, center.y + r));
        b.line_to(Point::new(center.x - inner, center.y + inner));
        b.line_to(Point::new(center.x - r, center.y));
        b.line_to(Point::new(center.x - inner, center.y - inner));
        b.close();
    });
    frame.fill(&p, color);
}

/// Helper to create a `canvas` widget for the avatar.
pub fn avatar_canvas_widget<'a, M: Clone + 'a>(
    pose: AvatarPose,
    model: &'a Avatar2DModel,
    status_tone: UiStatusTone,
    on_local_cursor: fn(Point) -> M,
    on_drag_start: Option<M>,
) -> canvas::Canvas<AvatarCanvas<'a, M>, M> {
    iced::widget::canvas(AvatarCanvas {
        pose,
        model,
        status_tone,
        on_local_cursor,
        on_drag_start,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_spec(anchor: [f32; 2], offset: [f32; 2], scale: f32) -> Layer2DSpec {
        Layer2DSpec {
            id: "layer".to_string(),
            file: "layer.png".to_string(),
            z_index: 0,
            role: Layer2DRole::Head,
            anchor,
            offset,
            scale,
            eye_range: None,
            sway_factor: 0.0,
            emotion_filter: None,
            mouth_shape: None,
            blink_state: None,
        }
    }

    #[test]
    fn custom_layer_placement_centers_full_canvas_layer_in_portrait_viewport() {
        let bounds = Size::new(260.0, 320.0);
        let spec = test_spec([0.5, 0.5], [0.0, 0.0], 1.0);
        let (scale, pivot, local_rect) =
            compute_custom_layer_placement(bounds, 512.0, 512.0, 512, 512, &spec);

        let expected_scale = 260.0 / 512.0;
        assert!((scale - expected_scale).abs() < 1e-5);
        assert!((pivot.x - 130.0).abs() < 1e-4);
        assert!((pivot.y - 160.0).abs() < 1e-4);

        let left = pivot.x + local_rect.x;
        let right = left + local_rect.width;
        let top = pivot.y + local_rect.y;
        let bottom = top + local_rect.height;

        assert!((left - 0.0).abs() < 1e-4);
        assert!((right - 260.0).abs() < 1e-4);
        assert!((top - 30.0).abs() < 1e-4);
        assert!((bottom - 290.0).abs() < 1e-4);
    }

    #[test]
    fn custom_layer_placement_respects_cropped_layer_offset() {
        let bounds = Size::new(260.0, 320.0);
        let spec = test_spec([0.5, 0.5], [0.0, 40.0], 1.0);
        let (scale, pivot, local_rect) =
            compute_custom_layer_placement(bounds, 512.0, 512.0, 128, 128, &spec);

        assert!((pivot.x - 130.0).abs() < 1e-4);
        assert!((pivot.y - (160.0 + 40.0 * scale)).abs() < 1e-4);

        let center_x = pivot.x + local_rect.x + local_rect.width * 0.5;
        assert!((center_x - 130.0).abs() < 1e-4);
    }

    #[test]
    fn builtin_neck_top_overlaps_behind_chin_in_neutral_and_pitched_up_poses() {
        for body_dy in [0.0_f32, -3.0, -11.0] {
            for head_pitch in [0.0_f32, 0.5, 1.0] {
                let (neck_top_y, chin_bottom_y) =
                    builtin_neck_and_chin_global_y(body_dy, head_pitch);
                assert!(
                    neck_top_y < chin_bottom_y,
                    "neck top ({neck_top_y}) must stay strictly above chin bottom ({chin_bottom_y}) for body_dy={body_dy}, head_pitch={head_pitch}"
                );
            }
        }
    }
}
