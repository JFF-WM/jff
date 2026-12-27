//! `jff msg cursor-image`: the cursor as pixels, for a client far away that draws it itself.

use crate::feature::window_stream::ws::base64_encode;
use crate::render::cursor::RenderCursor;
use crate::state::JffState;

/// Themed cursors are sent this much larger: a phone has small pixels.
const TIMES: i32 = 3;

struct Picture {
    rgba: Vec<u8>,
    size: (i32, i32),
    hotspot: (i32, i32),
    /// Its pixels for one of the screen.
    scale: f64,
}

impl JffState {
    /// The reply of `cursor-image`. Without the picture when the client has it: `known` is its number.
    pub(crate) fn cursor_image_json(&mut self, known: Option<u64>) -> Result<String, String> {
        let cursor = if self.session_locked() {
            RenderCursor::Hidden
        } else {
            self.cursor.client_cursor()
        };
        // An animated one stands still.
        let look = cursor.look(0, 1.0);
        let number = self.cursor.number(&look);
        if known == Some(number) {
            return Ok(format!(
                "{{\"ok\":true,\"number\":{number},\"same\":true}}\n"
            ));
        }
        let Some(look) = look else {
            return Ok(format!(
                "{{\"ok\":true,\"number\":{number},\"same\":false,\"hidden\":true}}\n"
            ));
        };
        let picture = match self.cursor.themed_picture(TIMES) {
            Some((themed, scale)) => {
                let frame = themed.frame(0);
                // The bytes of `Argb8888` are blue, green, red, alpha.
                let mut rgba = frame.pixels.clone();
                rgba.chunks_exact_mut(4).for_each(|px| px.swap(0, 2));
                Picture {
                    rgba,
                    size: frame.size,
                    hotspot: (frame.hotspot.x, frame.hotspot.y),
                    scale,
                }
            }
            None => Picture {
                rgba: self.capture_cursor_image(cursor, &look, 1.0, 0)?.rgba,
                size: look.size,
                hotspot: look.hotspot,
                scale: 1.0,
            },
        };
        Ok(format!(
            "{{\"ok\":true,\"number\":{number},\"same\":false,\"hidden\":false,\"width\":{},\"height\":{},\"hot_x\":{},\"hot_y\":{},\"scale\":{:.3},\"rgba\":\"{}\"}}\n",
            picture.size.0,
            picture.size.1,
            picture.hotspot.0,
            picture.hotspot.1,
            picture.scale,
            base64_encode(&picture.rgba),
        ))
    }
}
