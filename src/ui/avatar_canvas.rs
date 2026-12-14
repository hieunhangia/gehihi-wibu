use std::f32::consts::PI;

use iced::mouse;
use iced::widget::canvas::{self, Action, Frame, Geometry, Program};
use iced::{Event, Point, Rectangle, Renderer, Size, Theme, Vector};

use crate::avatar::pack2d::{
    Layer2DRole, Layer2DSpec, LoadedAvatarPack2D, layer_visible_for_pose,
};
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
}
