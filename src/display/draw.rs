//! One recorded drawing operation, and how to replay it.
//!
//! Immediate-mode drawing paints in call order, which is usually what you want and
//! occasionally exactly wrong: a drop-down list, a modal dialog or a tooltip has to appear
//! above widgets that are declared *after* it. Packages were working around this by
//! recording their own draw calls -- one of them literally swapped the `retros.draw_*`
//! functions for recorders mid-frame -- which is a lot of machinery for every package to
//! reinvent, and easy to get subtly wrong.
//!
//! So the engine records instead. An app selects a layer, keeps drawing exactly as before,
//! and the kernel replays each layer in ascending order when the tick returns. Layer 0
//! draws straight through, so nothing that never touches layers pays for any of this.

use crate::runtime::SpriteId;

use super::{Font, FrameBuffer, Rect};

#[derive(Debug, Clone)]
pub enum DrawOp {
    Clear { color: u32 },
    Pixel { x: i32, y: i32, color: u32 },
    Rect { x: i32, y: i32, w: i32, h: i32, color: u32, filled: bool },
    Line { x0: i32, y0: i32, x1: i32, y1: i32, color: u32 },
    Text { x: i32, y: i32, text: String, color: u32 },
    Sprite { sprite: SpriteId, x: i32, y: i32 },
}

/// A recorded operation, together with the clip that was in force when it was issued.
///
/// The clip has to travel with the operation: by the time a deferred layer is replayed the
/// app has long since popped it, and replaying a clipped list without its clip would let a
/// scrolling pane's contents spill over the rest of the window.
#[derive(Debug, Clone)]
pub struct RecordedOp {
    pub clip: Rect,
    pub op: DrawOp,
}

impl DrawOp {
    /// Draw into `fb`. `sprites` is the issuing app's sprite table.
    pub fn apply(&self, fb: &mut FrameBuffer, font: &Font, sprites: &[FrameBuffer]) {
        match self {
            Self::Clear { color } => fb.clear(*color),
            Self::Pixel { x, y, color } => fb.draw_pixel(*x, *y, *color),
            Self::Rect { x, y, w, h, color, filled } => {
                fb.draw_rect(*x, *y, *w, *h, *color, *filled)
            }
            Self::Line { x0, y0, x1, y1, color } => fb.draw_line(*x0, *y0, *x1, *y1, *color),
            Self::Text { x, y, text, color } => fb.draw_text(*x, *y, text, *color, font),
            Self::Sprite { sprite, x, y } => {
                if let Some(src) = sprites.get(*sprite as usize) {
                    fb.blit(src, *x, *y);
                }
            }
        }
    }
}

/// Replay recorded operations, restoring the clip each one was issued under.
///
/// The buffer's clip is left as it was found, so a caller that had its own clip in force
/// -- the compositor does not, but a future one might -- is not disturbed.
pub fn replay(ops: &[RecordedOp], fb: &mut FrameBuffer, font: &Font, sprites: &[FrameBuffer]) {
    let (sx, sy, sw, sh) = fb.clip();
    for recorded in ops {
        fb.reset_clip_to(recorded.clip.x, recorded.clip.y, recorded.clip.w, recorded.clip.h);
        recorded.op.apply(fb, font, sprites);
    }
    fb.reset_clip_to(sx, sy, sw, sh);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full(w: u32, h: u32) -> Rect {
        Rect { x: 0, y: 0, w, h }
    }

    #[test]
    fn layers_replay_in_the_order_they_are_given() {
        let mut fb = FrameBuffer::new(4, 4);
        let font = Font::builtin();
        let ops = vec![
            RecordedOp {
                clip: full(4, 4),
                op: DrawOp::Rect { x: 0, y: 0, w: 4, h: 4, color: 0xFFFF_0000, filled: true },
            },
            RecordedOp {
                clip: full(4, 4),
                op: DrawOp::Rect { x: 0, y: 0, w: 2, h: 2, color: 0xFF00_FF00, filled: true },
            },
        ];
        replay(&ops, &mut fb, &font, &[]);
        assert_eq!(fb.get_pixel(0, 0), 0xFF00_FF00, "later ops land on top");
        assert_eq!(fb.get_pixel(3, 3), 0xFFFF_0000);
    }

    #[test]
    fn a_recorded_clip_still_applies_when_it_is_replayed() {
        let mut fb = FrameBuffer::new(8, 8);
        fb.clear(0xFF00_0000);
        let font = Font::builtin();
        let ops = vec![RecordedOp {
            clip: Rect { x: 0, y: 0, w: 3, h: 3 },
            op: DrawOp::Rect { x: 0, y: 0, w: 8, h: 8, color: 0xFFFF_0000, filled: true },
        }];
        replay(&ops, &mut fb, &font, &[]);
        assert_eq!(fb.get_pixel(2, 2), 0xFFFF_0000);
        assert_eq!(fb.get_pixel(4, 4), 0xFF00_0000, "the clip travels with the op");
    }

    #[test]
    fn replaying_leaves_the_buffers_own_clip_alone() {
        let mut fb = FrameBuffer::new(8, 8);
        fb.set_clip(1, 1, 4, 4);
        let font = Font::builtin();
        replay(
            &[RecordedOp { clip: full(8, 8), op: DrawOp::Clear { color: 0xFF00_00FF } }],
            &mut fb,
            &font,
            &[],
        );
        assert_eq!(fb.clip(), (1, 1, 4, 4));
    }
}
