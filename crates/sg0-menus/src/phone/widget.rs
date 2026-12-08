//! The phone's widget over the scene, top left (`Game.exe` 0x475860, drawn by the scene's
//! 0x43F790 whether the phone is out or not): the date and its weekday, the new message
//! mark, and the handset ringing for a call, Amadeus or a message.
//!
//! Its pointer region (layer 6, index 10) belongs to the dialogue's input (0x489E10), which
//! lights the widget while the pointer is on it and turns a click there into L2 and R2,
//! the phone's key.

use crate::draw::{Alpha, Blend, DrawCmd, DrawList, Rect, Surface};
use crate::script::ScriptVars;

/// The widget shows (fading in and out by 16 a frame).
const SF_SHOWN: usize = 2608;
/// Ring for three seconds: a message came (cleared once seen).
const SF_RING: usize = 2742;
/// A call comes in, Amadeus calls (the screens in place of the home screen).
const SF_CALL: usize = 2740;
const SF_AMADEUS: usize = 2743;
const SF_NEW_MESSAGE: usize = 2741;
/// The story's date, as YYMMDD from 2000.
const SW_DATE: usize = 1029;
/// Frames a message rings.
const RING_FRAMES: i32 = 180;
/// Days in each month (`Game.exe` 0x5CB610).
const MONTH_DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
/// The widget's pointer region.
pub const LAYER: u8 = 6;
pub const INDEX: u16 = 10;
const SHEET: Surface = Surface::MESWIN;

/// The widget's own state (`Game.exe` 0x198A360 to 0x198A370), kept by the host across
/// frames.
#[derive(Debug, Default)]
pub struct PhoneWidget {
    /// Opacity, 0 to 256.
    fade: i32,
    /// Frames left of a message's ring.
    ring: i32,
    /// The ringing animation: draws of the frame shown, and the frame (28 of them).
    tick: u32,
    frame: u32,
}

impl PhoneWidget {
    /// `Game.exe` 0x475860. `skipping`: fast forward is on (0x2EE565C), which hides the
    /// widget at once; `hovered`: the dialogue's input saw the pointer on it.
    pub fn draw(
        &mut self,
        vars: &mut impl ScriptVars,
        skipping: bool,
        hovered: bool,
        out: &mut DrawList,
    ) {
        if vars.flag(SF_RING) {
            self.ring = RING_FRAMES;
            vars.set_flag(SF_RING, false);
        }
        if !vars.flag(SF_SHOWN) {
            if self.fade == 0 {
                return;
            }
            self.fade = if skipping { 0 } else { self.fade - 16 };
        } else if self.fade <= 0xFF {
            self.fade = if skipping { 0x100 } else { self.fade + 16 };
        }
        if self.fade == 0 {
            return;
        }
        let a: Alpha = self.fade;
        self.ring = (self.ring - 1).max(0);
        let ringing = vars.flag(SF_CALL) || vars.flag(SF_AMADEUS) || self.ring != 0;
        if ringing {
            self.tick += 1;
            if self.tick > 2 {
                self.tick = 0;
                self.frame = if self.frame + 1 < 28 {
                    self.frame + 1
                } else {
                    0
                };
            }
            let src = Rect::new(
                ((self.frame % 7) * 180) as f32,
                ((self.frame / 7) * 204) as f32,
                174.0,
                198.0,
            );
            let dst = Rect::new(0.0, 0.0, 348.0, 396.0);
            out.stretched(SHEET, src, dst, 0xFF_FFFF, a);
        }
        // The widget's plate, wiped in through its mask as it fades.
        out.push(DrawCmd::Masked {
            surface: SHEET,
            src: Rect::new(1926.0, 1020.0, 270.0, 144.0),
            mask: SHEET,
            mask_at: [1926.0, 1170.0],
            dst: [30.0, 36.0],
            color: 0xFF_FFFF,
            level: (a * 0x110) >> 8,
            range: 16,
            blend: Blend::Alpha,
        });
        if hovered {
            let src = Rect::new(0.0, 1536.0, 300.0, 174.0);
            out.sprite(SHEET, src, 18.0, 18.0, 256);
        }
        out.hit(LAYER, INDEX, Rect::new(42.0, 42.0, 246.0, 126.0));
        if ringing {
            let sx = if vars.flag(SF_CALL) {
                2058.0
            } else if vars.flag(SF_AMADEUS) {
                1926.0
            } else {
                2190.0
            };
            out.sprite(SHEET, Rect::new(sx, 1320.0, 126.0, 108.0), 102.0, 54.0, a);
            return;
        }
        draw_date(vars, a, out);
    }

    /// The widget fades or rings: the host keeps drawing frames.
    pub fn is_animating(&self, vars: &impl ScriptVars) -> bool {
        let fading = if vars.flag(SF_SHOWN) {
            self.fade <= 0xFF
        } else {
            self.fade != 0
        };
        let ringing = vars.flag(SF_CALL) || vars.flag(SF_AMADEUS) || self.ring != 0;
        fading || (self.fade != 0 && ringing) || vars.flag(SF_RING)
    }
}

/// The date as month/day in big digits, its weekday, and the new message mark.
fn draw_date(vars: &impl ScriptVars, a: Alpha, out: &mut DrawList) {
    // The game reads it unsigned.
    let date = vars.work(SW_DATE) as u32;
    let (year, month) = (date / 10000, (date % 10000) / 100);
    let day = date % 100;
    let digit = |d: u32| Rect::new((d * 60 + 342) as f32, 816.0, 54.0, 66.0);
    // A month's tens can only be 1: the game draws that digit's cell.
    let month_x = if month / 10 != 0 {
        out.sprite(SHEET, digit(1), 36.0, 78.0, a);
        66.0
    } else {
        60.0
    };
    out.sprite(SHEET, digit(month % 10), month_x, 78.0, a);
    out.sprite(SHEET, Rect::new(942.0, 816.0, 36.0, 66.0), 102.0, 78.0, a);
    let tens = day / 10;
    match tens {
        0 => {}
        1 => out.sprite(SHEET, digit(1), 126.0, 78.0, a),
        t => out.sprite(SHEET, digit(t), 120.0, 78.0, a),
    }
    let ones_x = if tens == 0 { 138.0 } else { 156.0 };
    out.sprite(SHEET, digit(day % 10), ones_x, 78.0, a);
    let wd = weekday(year + 2000, month, day) as f32;
    let src = Rect::new(2370.0, wd * 48.0 + 1098.0, 96.0, 42.0);
    out.sprite(SHEET, src, 192.0, 102.0, a);
    if vars.flag(SF_NEW_MESSAGE) {
        let src = Rect::new(2322.0, 1392.0, 42.0, 36.0);
        out.sprite(SHEET, src, 192.0, 66.0, a);
    }
}

/// `Game.exe` 0x470140: the weekday, 0 for Sunday, of a day of 2010 (which starts on a
/// Friday) or of any other year taken as starting on a Saturday, as 2011 does; February
/// has 28 days. Months past 12 count the twelve only (the game reads past its table).
fn weekday(year: u32, month: u32, day: u32) -> u32 {
    if year == 0 || month == 0 || day == 0 {
        return 0;
    }
    let first = if year == 2010 { 5 } else { 6 };
    let before: u32 = MONTH_DAYS.iter().take(month as usize - 1).sum();
    (first + before + day - 1) % 7
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekdays_of_the_story() {
        // 28 July 2010 was a Wednesday; 1 January 2011 a Saturday.
        assert_eq!(weekday(2010, 7, 28), 3);
        assert_eq!(weekday(2011, 1, 1), 6);
        assert_eq!(weekday(2010, 12, 31), 5);
    }
}
