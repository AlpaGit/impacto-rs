//! Sound instructions as `Game.exe` runs them (group 00 handlers 0x480A40 to 0x482430): the
//! words and flags the scripts read back, the fades they leave in `$W[2190]` and `$W[2191]`,
//! and an event carrying the operands for the host's mixer.

use crate::decode::Op;
use crate::event::VmEvent;
use crate::vars;
use crate::vm::{Ctx, Fault, Flow, Operands, Vm};

/// Sound effect channels (0x2ED16E0, 0x98 bytes each; voices follow at 3 to 5).
pub(crate) const SE_CHANNELS: usize = 3;
/// What the game's channel record keeps when nothing is requested.
pub(crate) const NO_SOUND: i32 = -1;

impl Vm {
    pub(crate) fn sound<S, F>(
        &mut self,
        id: usize,
        op: Op,
        o: &mut Operands,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        match op {
            // 0x480A40. Type 2 reads its mode from a second expression (the load path passes
            // flag 2484 there). A track past 9999 stops the music, the track already asked
            // for does nothing.
            Op::BGMplay => {
                let mut mode = o.byte()?;
                let track = self.eval(id, o.expr()?)?;
                if mode == 2 {
                    // The game keeps the whole word; the modes in use are 0 to 4.
                    mode = self.eval(id, o.expr()?)? as u8;
                }
                if track > 9999 {
                    // The request ends; the player fades out by its default (0x480A9C).
                    self.globals[vars::SW_BGMREQNO] = 0xFFFF;
                    (ctx.events)(VmEvent::BgmStop {
                        immediate: false,
                        fade: 0,
                    });
                } else if track != self.globals[vars::SW_BGMREQNO] {
                    self.hear_track(track)?;
                    // Crossfades (3, 4) keep the loop bit in mode - 3 (0x480AF1).
                    let looping = if mode >= 3 { mode - 3 } else { mode };
                    self.set_engine_flag(vars::SF_BGMMODE, looping != 0);
                    self.globals[vars::SW_BGMREQNO] = track;
                    let fade = std::mem::take(&mut self.globals[vars::SW_BGMFADE]);
                    (ctx.events)(VmEvent::Bgm { track, mode, fade });
                }
            }
            // 0x480D30: a fade out from `$W[2190]` that ends the thread's frame, or with a
            // non-zero byte the track stops looping and plays out, its word kept.
            Op::BGMstop => {
                if o.byte()? != 0 {
                    self.set_engine_flag(vars::SF_BGMMODE, false);
                    (ctx.events)(VmEvent::BgmStop {
                        immediate: true,
                        fade: 0,
                    });
                } else {
                    self.globals[vars::SW_BGMREQNO] = 0xFFFF;
                    let fade = std::mem::take(&mut self.globals[vars::SW_BGMFADE]);
                    (ctx.events)(VmEvent::BgmStop {
                        immediate: false,
                        fade,
                    });
                    return Ok(Flow::Block);
                }
            }
            // 0x480E30. Type 1 loads the effect paused, type 2 starts the loaded one. A loop
            // already asked for on the channel goes on. The game also stops a busy channel
            // and plays a frame later, and waits for a paused load: the host's mixer does
            // both at once here.
            Op::SEplay => {
                let channel = o.byte()?;
                let kind = o.byte()?;
                if kind == 2 {
                    (ctx.events)(VmEvent::SeResume { channel });
                    return Ok(Flow::Next);
                }
                let (se, looped) = self.eval2(id, o)?;
                let ch = usize::from(channel);
                if se > 9999 {
                    return Ok(Flow::Next);
                }
                let looped = looped == 1;
                if looped && self.se_requests.get(ch) == Some(&se) && kind == 0 {
                    return Ok(Flow::Next);
                }
                if let Some(request) = self.se_requests.get_mut(ch) {
                    *request = se;
                    self.globals[vars::SW_SEREQNO + ch] = if looped { se } else { 0xFFFF };
                }
                let fade = std::mem::take(&mut self.globals[vars::SW_SEFADE]);
                (ctx.events)(VmEvent::Se {
                    channel,
                    id: se,
                    looped,
                    prepare: kind == 1,
                    fade,
                });
                return Ok(Flow::Block);
            }
            // 0x481080: 0 to 2 fade a channel out from `$W[2191]`, 10 to 12 let channel
            // n - 10 play out (its request stays, 0x4812C3), 255 stops all three; the others
            // do nothing in SG0's scripts.
            Op::SEstop => {
                let channel = o.byte()?;
                let (stopped, fade, block, request_ends) = match channel {
                    0..=2 => {
                        let fade = std::mem::take(&mut self.globals[vars::SW_SEFADE]);
                        (
                            usize::from(channel)..usize::from(channel) + 1,
                            fade,
                            true,
                            true,
                        )
                    }
                    10..=12 => {
                        let ch = usize::from(channel - 10);
                        (ch..ch + 1, 0, false, false)
                    }
                    255 => (0..SE_CHANNELS, 0, true, true),
                    _ => return Ok(Flow::Next),
                };
                for ch in stopped {
                    if request_ends {
                        self.se_requests[ch] = NO_SOUND;
                    }
                    self.globals[vars::SW_SEREQNO + ch] = 0xFFFF;
                }
                (ctx.events)(VmEvent::SeStop { channel, fade });
                if block {
                    return Ok(Flow::Block);
                }
            }
            // 0x481D80 and 0x481E20: both end the thread's frame.
            Op::VoicePlay => {
                let channel = o.byte()?;
                let (file, looped) = self.eval2(id, o)?;
                (ctx.events)(VmEvent::Voice {
                    channel,
                    file,
                    looped: looped != 0,
                });
                return Ok(Flow::Block);
            }
            Op::VoiceStop => {
                let channel = o.byte()?;
                let fade = self.eval(id, o.expr()?)?;
                (ctx.events)(VmEvent::VoiceStop { channel, fade });
                return Ok(Flow::Block);
            }
            // 0x482230: flag 1208 says whether sound is paused.
            Op::SNDpause => {
                let paused = o.byte()? != 0;
                self.set_engine_flag(vars::SF_SOUNDPAUSE, paused);
                (ctx.events)(VmEvent::SoundPause(paused));
            }
            // 0x482430 (0x488F90): every channel back to rest.
            Op::ResetSoundAll => {
                self.se_requests = [NO_SOUND; SE_CHANNELS];
                (ctx.events)(VmEvent::SoundReset);
            }
            Op::SSEplay => {
                let se = self.eval(id, o.expr()?)?;
                (ctx.events)(VmEvent::SystemSe { id: se });
            }
            _ => return Err(Fault::BadOperand(0)),
        }
        Ok(Flow::Next)
    }

    /// The voice a line asks for (`Mes`, 0x47C1A9 to 0x47C2FD): none when the speaker's
    /// voice is off in the settings (`voice on[$W[2068 + character]]`, the character capped
    /// at 31). Without a voice, the setting at 0x2EE76B0 stops the one still playing on the
    /// page's channel.
    pub(crate) fn line_voice<S, F>(
        &mut self,
        page: u8,
        character: i32,
        voice: Option<i32>,
        ctx: &mut Ctx<S, F>,
    ) -> Option<i32>
    where
        F: FnMut(VmEvent<'_>),
    {
        let speaker = character.clamp(0, 31) as usize;
        let index = self.globals[vars::SW_VOICEMAP + speaker];
        let config = self.config();
        // Past the 33 saved switches the game reads its other settings; SG0 maps its
        // characters below 33.
        let on = usize::try_from(index)
            .ok()
            .and_then(|i| config.voice_on(i))
            .unwrap_or(true);
        let voice = voice.filter(|_| on);
        if voice.is_none() && config.cuts_voices() {
            (ctx.events)(VmEvent::VoiceStop {
                channel: page,
                fade: 0,
            });
        }
        voice
    }
}
