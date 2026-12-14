use iced::mouse;
use iced::widget::canvas::{self, Action, Frame, Geometry, Program};
use iced::{Event, Point, Rectangle, Renderer, Size, Theme, Vector};

use crate::avatar::pack2d::{Layer2DRole, Layer2DSpec, LoadedAvatarPack2D, layer_visible_for_pose};
use crate::avatar::state::AvatarPose;

pub struct AvatarCanvas<'a, M> {
    pub pose: AvatarPose,
    pub pack: &'a LoadedAvatarPack2D,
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
        draw_custom_pack(&mut frame, bounds.size(), self.pack, &self.pose);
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

fn compute_pack_content_bounds(pack: &LoadedAvatarPack2D) -> Rectangle {
    let canvas_w = if pack.canvas_width.is_finite() {
        pack.canvas_width.max(1.0)
    } else {
        1.0
    };
    let canvas_h = if pack.canvas_height.is_finite() {
        pack.canvas_height.max(1.0)
    } else {
        1.0
    };

    let mut min_x = 0.0_f32;
    let mut min_y = 0.0_f32;
    let mut max_x = canvas_w;
    let mut max_y = canvas_h;

    for layer in &pack.layers {
        let spec = &layer.spec;
        let cx = canvas_w * spec.anchor[0] + spec.offset[0];
        let cy = canvas_h * spec.anchor[1] + spec.offset[1];
        let w = (layer.width as f32) * spec.scale;
        let h = (layer.height as f32) * spec.scale;
        let left = cx - w * spec.anchor[0];
        let right = left + w;
        let top = cy - h * spec.anchor[1];
        let bottom = top + h;

        if left.is_finite()
            && right.is_finite()
            && top.is_finite()
            && bottom.is_finite()
            && w.is_finite()
            && h.is_finite()
        {
            min_x = min_x.min(left);
            min_y = min_y.min(top);
            max_x = max_x.max(right);
            max_y = max_y.max(bottom);
        }
    }

    Rectangle::new(
        Point::new(min_x, min_y),
        Size::new((max_x - min_x).max(1.0), (max_y - min_y).max(1.0)),
    )
}

fn compute_custom_layer_placement_in_content(
    bounds: Size,
    canvas_width: f32,
    canvas_height: f32,
    content_bounds: Rectangle,
    layer_width: u32,
    layer_height: u32,
    spec: &Layer2DSpec,
) -> (f32, Point, Rectangle) {
    let safe_bounds_w = if bounds.width.is_finite() {
        bounds.width.max(0.0)
    } else {
        0.0
    };
    let safe_bounds_h = if bounds.height.is_finite() {
        bounds.height.max(0.0)
    } else {
        0.0
    };
    let content_w = if content_bounds.width.is_finite() {
        content_bounds.width.max(1.0)
    } else {
        1.0
    };
    let content_h = if content_bounds.height.is_finite() {
        content_bounds.height.max(1.0)
    } else {
        1.0
    };
    let content_x = if content_bounds.x.is_finite() {
        content_bounds.x
    } else {
        0.0
    };
    let content_y = if content_bounds.y.is_finite() {
        content_bounds.y
    } else {
        0.0
    };

    let scale = (safe_bounds_w / content_w)
        .min(safe_bounds_h / content_h)
        .max(0.01);
    let ox = (safe_bounds_w - content_w * scale) * 0.5 - content_x * scale;
    let oy = (safe_bounds_h - content_h * scale) * 0.5 - content_y * scale;
    let pivot = Point::new(
        ox + (canvas_width * spec.anchor[0] + spec.offset[0]) * scale,
        oy + (canvas_height * spec.anchor[1] + spec.offset[1]) * scale,
    );
    let safe_layer_scale = if spec.scale.is_finite() && spec.scale > 0.0 {
        spec.scale
    } else {
        1.0
    };
    let draw_w = (layer_width as f32) * safe_layer_scale * scale;
    let draw_h = (layer_height as f32) * safe_layer_scale * scale;
    let local_rect = Rectangle::new(
        Point::new(-draw_w * spec.anchor[0], -draw_h * spec.anchor[1]),
        Size::new(draw_w, draw_h),
    );
    (scale, pivot, local_rect)
}

#[cfg_attr(not(test), allow(dead_code))]
fn compute_custom_layer_placement(
    bounds: Size,
    canvas_width: f32,
    canvas_height: f32,
    layer_width: u32,
    layer_height: u32,
    spec: &Layer2DSpec,
) -> (f32, Point, Rectangle) {
    compute_custom_layer_placement_in_content(
        bounds,
        canvas_width,
        canvas_height,
        Rectangle::new(Point::ORIGIN, Size::new(canvas_width, canvas_height)),
        layer_width,
        layer_height,
        spec,
    )
}

fn draw_custom_pack(frame: &mut Frame, bounds: Size, pack: &LoadedAvatarPack2D, pose: &AvatarPose) {
    let content_bounds = compute_pack_content_bounds(pack);
    for layer in &pack.layers {
        if !layer_visible_for_pose(&layer.spec, pose) {
            continue;
        }

        let spec = &layer.spec;
        let (scale, pivot, local_rect) = compute_custom_layer_placement_in_content(
            bounds,
            pack.canvas_width,
            pack.canvas_height,
            content_bounds,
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
                    frame.translate(Vector::new(0.0, (1.0 - pose.gesture_wave) * 30.0 * scale));
                    frame.rotate(pose.gesture_wave_phase.sin() * 0.35 * pose.gesture_wave);
                }
            }

            let handle = iced::widget::image::Handle::from_rgba(
                layer.width,
                layer.height,
                layer.rgba.to_vec(),
            );
            frame.draw_image(local_rect, &handle);
        });
    }
}

/// Helper to create a `canvas` widget for a custom 2D PNG pack avatar.
pub fn avatar_canvas_widget<'a, M: Clone + 'a>(
    pose: AvatarPose,
    pack: &'a LoadedAvatarPack2D,
    on_local_cursor: fn(Point) -> M,
    on_drag_start: Option<M>,
) -> canvas::Canvas<AvatarCanvas<'a, M>, M> {
    iced::widget::canvas(AvatarCanvas {
        pose,
        pack,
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

    fn make_test_pack(
        canvas_w: f32,
        canvas_h: f32,
        layer_w: u32,
        layer_h: u32,
    ) -> LoadedAvatarPack2D {
        use crate::avatar::pack2d::LoadedLayer2D;
        let spec = test_spec([0.5, 0.5], [0.0, 0.0], 1.0);
        LoadedAvatarPack2D {
            id: 1,
            name: "FullBody2D".to_string(),
            canvas_width: canvas_w,
            canvas_height: canvas_h,
            layers: vec![LoadedLayer2D {
                spec,
                width: layer_w,
                height: layer_h,
                rgba: std::sync::Arc::from([255_u8, 255, 255, 255]),
            }],
        }
    }

    #[test]
    fn tall_full_body_layer_contain_fits_within_portrait_wide_and_narrow_viewports() {
        let pack = make_test_pack(512.0, 512.0, 512, 1024);
        let content_bounds = compute_pack_content_bounds(&pack);
        let layer = &pack.layers[0];

        // 1. Portrait 260x320: fits vertically (height 1024 is constraining)
        let portrait = Size::new(260.0, 320.0);
        let (scale, pivot, rect) = compute_custom_layer_placement_in_content(
            portrait,
            pack.canvas_width,
            pack.canvas_height,
            content_bounds,
            layer.width,
            layer.height,
            &layer.spec,
        );
        let left = pivot.x + rect.x;
        let right = left + rect.width;
        let top = pivot.y + rect.y;
        let bottom = top + rect.height;
        assert!((scale - 320.0 / 1024.0).abs() < 1e-5);
        assert!(top >= -1e-4 && bottom <= portrait.height + 1e-4);
        assert!(left >= -1e-4 && right <= portrait.width + 1e-4);
        assert!((top - 0.0).abs() < 1e-4);
        assert!((bottom - 320.0).abs() < 1e-4);

        // 2. Wide landscape 800x320: fits vertically
        let wide = Size::new(800.0, 320.0);
        let (scale_w, pivot_w, rect_w) = compute_custom_layer_placement_in_content(
            wide,
            pack.canvas_width,
            pack.canvas_height,
            content_bounds,
            layer.width,
            layer.height,
            &layer.spec,
        );
        let left_w = pivot_w.x + rect_w.x;
        let right_w = left_w + rect_w.width;
        let top_w = pivot_w.y + rect_w.y;
        let bottom_w = top_w + rect_w.height;
        assert!((scale_w - 320.0 / 1024.0).abs() < 1e-5);
        assert!(top_w >= -1e-4 && bottom_w <= wide.height + 1e-4);
        assert!(left_w >= -1e-4 && right_w <= wide.width + 1e-4);
        assert!((top_w - 0.0).abs() < 1e-4);
        assert!((bottom_w - 320.0).abs() < 1e-4);

        // 3. Very narrow 100x500: fits horizontally (width 512 is constraining)
        let narrow = Size::new(100.0, 500.0);
        let (scale_n, pivot_n, rect_n) = compute_custom_layer_placement_in_content(
            narrow,
            pack.canvas_width,
            pack.canvas_height,
            content_bounds,
            layer.width,
            layer.height,
            &layer.spec,
        );
        let left_n = pivot_n.x + rect_n.x;
        let right_n = left_n + rect_n.width;
        let top_n = pivot_n.y + rect_n.y;
        let bottom_n = top_n + rect_n.height;
        assert!((scale_n - 100.0 / 512.0).abs() < 1e-5);
        assert!(top_n >= -1e-4 && bottom_n <= narrow.height + 1e-4);
        assert!(left_n >= -1e-4 && right_n <= narrow.width + 1e-4);
        assert!((left_n - 0.0).abs() < 1e-4);
        assert!((right_n - 100.0).abs() < 1e-4);
    }
}
