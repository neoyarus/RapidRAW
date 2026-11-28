// Masks drawn on the canvas are stored in the coordinates of the image as it is displayed: after
// its 90° orientation, flips and straightening rotation, but before cropping. `frame` records that
// display frame next to the mask geometry, so the geometry can be carried over to whatever frame
// the image is shown in now and the mask stays on the same part of the photo.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const FRAME_KEY: &str = "frame";
const SENTINEL: f64 = -9999.0;
const AI_MASK_TYPES: [&str; 6] = [
    "ai-subject",
    "ai-foreground",
    "ai-sky",
    "ai-text",
    "ai-face",
    "ai-depth",
];
// Mask types that keep the transform they were drawn under in their own parameters, which their
// renderers use to map between the display and the source image.
const OWN_TRANSFORM_TYPES: [&str; 3] = ["color", "luminance", "match-brush"];
const TRANSFORM_KEYS: [&str; 4] = [
    "rotation",
    "flipHorizontal",
    "flipVertical",
    "orientationSteps",
];

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ImageFrame {
    pub rotation: f64,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    pub orientation_steps: u8,
    // Size of the unoriented image, in the units the mask coordinates use.
    pub width: f64,
    pub height: f64,
}

impl ImageFrame {
    fn from_value(value: &Value) -> Option<Self> {
        let frame: Self = serde_json::from_value(value.clone()).ok()?;
        (frame.width > 0.0 && frame.height > 0.0).then_some(frame)
    }

    fn with_transform_of(self, transform: &Value) -> Self {
        Self {
            rotation: transform["rotation"].as_f64().unwrap_or(0.0),
            flip_horizontal: transform["flipHorizontal"].as_bool().unwrap_or(false),
            flip_vertical: transform["flipVertical"].as_bool().unwrap_or(false),
            orientation_steps: (transform["orientationSteps"].as_u64().unwrap_or(0) % 4) as u8,
            ..self
        }
    }

    fn display_size(&self) -> (f64, f64) {
        if self.orientation_steps % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    // Same mapping as `masks::transform::output_to_source`, at full resolution and uncropped.
    pub fn display_to_source(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (w, h) = self.display_size();
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        let (dx, dy) = (x - w / 2.0, y - h / 2.0);
        let x = dx * cos + dy * sin + w / 2.0;
        let y = -dx * sin + dy * cos + h / 2.0;
        let x = if self.flip_horizontal { w - x } else { x };
        let y = if self.flip_vertical { h - y } else { y };
        match self.orientation_steps {
            1 => (y, w - x),
            2 => (w - x, h - y),
            3 => (h - y, x),
            _ => (x, y),
        }
    }

    pub fn source_to_display(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (w, h) = self.display_size();
        let (x, y) = match self.orientation_steps {
            1 => (w - y, x),
            2 => (w - x, h - y),
            3 => (y, h - x),
            _ => (x, y),
        };
        let x = if self.flip_horizontal { w - x } else { x };
        let y = if self.flip_vertical { h - y } else { y };
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        let (dx, dy) = (x - w / 2.0, y - h / 2.0);
        (dx * cos - dy * sin + w / 2.0, dx * sin + dy * cos + h / 2.0)
    }
}

fn map_point(
    params: &mut Value,
    x_key: &str,
    y_key: &str,
    map: &impl Fn((f64, f64)) -> (f64, f64),
) {
    let (Some(x), Some(y)) = (params[x_key].as_f64(), params[y_key].as_f64()) else {
        return;
    };
    if x <= SENTINEL || y <= SENTINEL {
        return;
    }
    let (x, y) = map((x, y));
    params[x_key] = json!(x);
    params[y_key] = json!(y);
}

fn map_lines(params: &mut Value, map: &impl Fn((f64, f64)) -> (f64, f64)) {
    let Some(lines) = params.get_mut("lines").and_then(Value::as_array_mut) else {
        return;
    };
    for line in lines {
        let Some(points) = line.get_mut("points").and_then(Value::as_array_mut) else {
            continue;
        };
        for point in points {
            map_point(point, "x", "y", map);
        }
    }
}

fn map_pen_points(params: &mut Value, map: &impl Fn((f64, f64)) -> (f64, f64)) {
    let Some(points) = params.get_mut("points").and_then(Value::as_array_mut) else {
        return;
    };
    for point in points {
        let (Some(x), Some(y)) = (point["x"].as_f64(), point["y"].as_f64()) else {
            continue;
        };
        let (mx, my) = map((x, y));
        // Handles are offsets from their point, so they turn with it.
        for (hx, hy) in [("inX", "inY"), ("outX", "outY")] {
            if let (Some(dx), Some(dy)) = (point[hx].as_f64(), point[hy].as_f64()) {
                let (ex, ey) = map((x + dx, y + dy));
                point[hx] = json!(ex - mx);
                point[hy] = json!(ey - my);
            }
        }
        point["x"] = json!(mx);
        point["y"] = json!(my);
    }
}

fn map_geometry(mask_type: &str, params: &mut Value, map: impl Fn((f64, f64)) -> (f64, f64)) {
    match mask_type {
        "radial" | "rectangle" => {
            if let (Some(cx), Some(cy)) = (params["centerX"].as_f64(), params["centerY"].as_f64())
                && cx > SENTINEL
                && cy > SENTINEL
            {
                let (sin, cos) = params["rotation"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .to_radians()
                    .sin_cos();
                let (center_x, center_y) = map((cx, cy));
                let (axis_x, axis_y) = map((cx + cos, cy + sin));
                let rotation = (axis_y - center_y).atan2(axis_x - center_x).to_degrees();
                params["centerX"] = json!(center_x);
                params["centerY"] = json!(center_y);
                params["rotation"] = json!(rotation);
            }
        }
        "linear" => {
            map_point(params, "startX", "startY", &map);
            map_point(params, "endX", "endY", &map);
        }
        "color" | "luminance" => map_point(params, "targetX", "targetY", &map),
        "brush" | "flow" | "match-brush" => map_lines(params, &map),
        "pen" => map_pen_points(params, &map),
        _ => {}
    }
}

fn set_transform_keys(params: &mut Value, transform: &Value) {
    for key in TRANSFORM_KEYS {
        params[key] = transform.get(key).cloned().unwrap_or(Value::Null);
    }
}

fn frame_of(mask_type: &str, params: &Value) -> Option<ImageFrame> {
    let frame = ImageFrame::from_value(params.get(FRAME_KEY)?)?;
    if OWN_TRANSFORM_TYPES.contains(&mask_type) {
        return Some(frame.with_transform_of(params));
    }
    Some(frame)
}

// Brings a sub-mask's geometry into the frame the image is shown in under `transform` (the
// adjustments carrying the image's rotation, flips and orientation). Masks without a frame are
// left as they are: they were saved before frames existed, or belong to a video, whose masks
// are placed by its own tracks and keyframes.
pub fn follow_image_transform(mask_type: &str, params: &mut Value, transform: &Value) {
    if !params.is_object() {
        return;
    }
    let Some(frame) = frame_of(mask_type, params) else {
        return;
    };
    if AI_MASK_TYPES.contains(&mask_type) {
        // AI results live in the unrotated source frame, so they only need the current transform.
        params[FRAME_KEY] = json!(frame.with_transform_of(transform));
        set_transform_keys(params, transform);
        return;
    }
    let current = frame.with_transform_of(transform);
    if frame != current && !params["isInitialDraw"].as_bool().unwrap_or(false) {
        map_geometry(mask_type, params, |point| {
            current.source_to_display(frame.display_to_source(point))
        });
    }
    params[FRAME_KEY] = json!(current);
    if OWN_TRANSFORM_TYPES.contains(&mask_type) {
        set_transform_keys(params, transform);
    }
}

// The transform of `adjustments` without its straightening rotation, for previews that are
// rendered unrotated and turned on screen.
pub fn unrotated_transform(adjustments: &Value) -> Value {
    let mut transform = json!({});
    for key in TRANSFORM_KEYS {
        transform[key] = adjustments.get(key).cloned().unwrap_or(Value::Null);
    }
    transform["rotation"] = json!(0.0);
    transform
}

// Frames belong to one image. Masks copied to other images drop them and keep their position in
// the display, as they always have.
pub fn strip_mask_frames(adjustments: &mut Value) {
    let containers = adjustments.get_mut("masks").and_then(Value::as_array_mut);
    for container in containers.into_iter().flatten() {
        let sub_masks = container.get_mut("subMasks").and_then(Value::as_array_mut);
        for sub_mask in sub_masks.into_iter().flatten() {
            if let Some(params) = sub_mask
                .get_mut("parameters")
                .and_then(Value::as_object_mut)
            {
                params.remove(FRAME_KEY);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: f64 = 600.0;
    const HEIGHT: f64 = 400.0;

    fn frame(rotation: f64, flip_horizontal: bool, orientation_steps: u8) -> ImageFrame {
        ImageFrame {
            rotation,
            flip_horizontal,
            flip_vertical: false,
            orientation_steps,
            width: WIDTH,
            height: HEIGHT,
        }
    }

    fn transform(rotation: f64, flip_horizontal: bool, orientation_steps: u8) -> Value {
        json!({
            "rotation": rotation,
            "flipHorizontal": flip_horizontal,
            "flipVertical": false,
            "orientationSteps": orientation_steps,
        })
    }

    fn assert_close((ax, ay): (f64, f64), (bx, by): (f64, f64)) {
        assert_within((ax, ay), (bx, by), 1e-6);
    }

    fn assert_within((ax, ay): (f64, f64), (bx, by): (f64, f64), tolerance: f64) {
        assert!(
            (ax - bx).abs() < tolerance && (ay - by).abs() < tolerance,
            "({ax}, {ay}) != ({bx}, {by})"
        );
    }

    #[test]
    fn display_and_source_coordinates_round_trip() {
        for orientation_steps in 0..4 {
            for flip in [false, true] {
                let frame = ImageFrame {
                    flip_vertical: !flip,
                    ..frame(7.5, flip, orientation_steps)
                };
                let point = (123.0, 45.0);
                assert_close(
                    frame.source_to_display(frame.display_to_source(point)),
                    point,
                );
            }
        }
    }

    #[test]
    fn matches_the_render_transform() {
        use crate::masks::transform::{TransformParams, output_to_source};
        for orientation_steps in 0..4 {
            let frame = ImageFrame {
                flip_vertical: true,
                ..frame(-12.0, true, orientation_steps)
            };
            let tf = TransformParams {
                rotation: -12.0,
                flip_horizontal: true,
                flip_vertical: true,
                orientation_steps,
                width: 0,
                height: 0,
                scale: 1.0,
                crop_offset: (0.0, 0.0),
            };
            let to_source = output_to_source(&tf, WIDTH as u32, HEIGHT as u32);
            let (x, y) = to_source(210.0, 95.0);
            // The renderer works in f32.
            assert_within(
                frame.display_to_source((210.0, 95.0)),
                (x as f64, y as f64),
                1e-3,
            );
        }
    }

    #[test]
    fn quarter_turns_carry_masks_to_the_rotated_display() {
        let mut params = json!({
            "centerX": 100.0, "centerY": 50.0, "radiusX": 40.0, "radiusY": 20.0, "rotation": 0.0,
            "frame": frame(0.0, false, 0),
        });
        follow_image_transform("radial", &mut params, &transform(0.0, false, 1));

        assert_close(
            (
                params["centerX"].as_f64().unwrap(),
                params["centerY"].as_f64().unwrap(),
            ),
            (HEIGHT - 50.0, 100.0),
        );
        assert!((params["rotation"].as_f64().unwrap() - 90.0).abs() < 1e-6);
        assert_eq!(params["frame"]["orientationSteps"], json!(1));
        assert_eq!(params["radiusX"], json!(40.0));
    }

    #[test]
    fn straightening_rotates_strokes_around_the_image_center() {
        let mut params = json!({
            "lines": [{ "points": [{ "x": WIDTH / 2.0 + 100.0, "y": HEIGHT / 2.0 }, { "x": -10000.0, "y": -10000.0 }] }],
            "frame": frame(0.0, false, 0),
        });
        follow_image_transform("brush", &mut params, &transform(90.0, false, 0));

        let point = &params["lines"][0]["points"][0];
        assert_close(
            (point["x"].as_f64().unwrap(), point["y"].as_f64().unwrap()),
            (WIDTH / 2.0, HEIGHT / 2.0 + 100.0),
        );
        assert_eq!(
            params["lines"][0]["points"][1],
            json!({ "x": -10000.0, "y": -10000.0 })
        );
    }

    #[test]
    fn masks_without_a_frame_keep_their_display_position() {
        let mut radial = json!({ "centerX": 100.0, "centerY": 50.0, "rotation": 0.0 });
        let before = radial.clone();
        follow_image_transform("radial", &mut radial, &transform(30.0, true, 1));
        assert_eq!(radial, before);
    }

    #[test]
    fn color_targets_follow_and_take_the_current_transform() {
        let mut params = json!({
            "targetX": 10.0, "targetY": 20.0,
            "rotation": 0.0, "flipHorizontal": false, "flipVertical": false, "orientationSteps": 0,
            "frame": frame(0.0, false, 0),
        });
        follow_image_transform("color", &mut params, &transform(0.0, true, 0));

        assert_close(
            (
                params["targetX"].as_f64().unwrap(),
                params["targetY"].as_f64().unwrap(),
            ),
            (WIDTH - 10.0, 20.0),
        );
        assert_eq!(params["flipHorizontal"], json!(true));
    }

    #[test]
    fn copied_masks_drop_their_frame() {
        let mut adjustments = json!({ "masks": [{ "subMasks": [{ "parameters": { "centerX": 1.0, "frame": frame(0.0, false, 0) } }] }] });
        strip_mask_frames(&mut adjustments);
        assert_eq!(
            adjustments["masks"][0]["subMasks"][0]["parameters"],
            json!({ "centerX": 1.0 })
        );
    }

    #[test]
    fn rectangles_and_pen_handles_turn_with_the_image() {
        let mut rectangle = json!({
            "centerX": 100.0, "centerY": 50.0, "width": 80.0, "height": 20.0, "rotation": 10.0,
            "frame": frame(0.0, false, 0),
        });
        follow_image_transform("rectangle", &mut rectangle, &transform(0.0, false, 1));
        assert_close(
            (
                rectangle["centerX"].as_f64().unwrap(),
                rectangle["centerY"].as_f64().unwrap(),
            ),
            (HEIGHT - 50.0, 100.0),
        );
        assert!((rectangle["rotation"].as_f64().unwrap() - 100.0).abs() < 1e-6);
        assert_eq!(rectangle["width"], json!(80.0));

        let mut pen = json!({
            "points": [{ "id": "a", "x": 100.0, "y": 50.0, "inX": 10.0, "inY": 0.0, "outX": 0.0, "outY": 5.0 }],
            "frame": frame(0.0, false, 0),
        });
        follow_image_transform("pen", &mut pen, &transform(0.0, false, 1));
        let point = &pen["points"][0];
        assert_close(
            (point["x"].as_f64().unwrap(), point["y"].as_f64().unwrap()),
            (HEIGHT - 50.0, 100.0),
        );
        assert_close(
            (
                point["inX"].as_f64().unwrap(),
                point["inY"].as_f64().unwrap(),
            ),
            (0.0, 10.0),
        );
        assert_close(
            (
                point["outX"].as_f64().unwrap(),
                point["outY"].as_f64().unwrap(),
            ),
            (-5.0, 0.0),
        );
    }

    #[test]
    fn ai_masks_take_the_current_transform_once_they_have_a_frame() {
        let stored = json!({ "maskDataBase64": "data", "rotation": 0.0, "orientationSteps": 0 });
        let mut unframed = stored.clone();
        follow_image_transform("ai-sky", &mut unframed, &transform(-3.5, true, 1));
        assert_eq!(unframed, stored);

        let mut framed = stored.clone();
        framed["frame"] = json!(frame(0.0, false, 0));
        follow_image_transform("ai-sky", &mut framed, &transform(-3.5, true, 1));
        assert_eq!(framed["rotation"], json!(-3.5));
        assert_eq!(framed["flipHorizontal"], json!(true));
        assert_eq!(framed["orientationSteps"], json!(1));
        assert_eq!(framed["frame"]["orientationSteps"], json!(1));
        assert_eq!(framed["maskDataBase64"], json!("data"));
    }
}
