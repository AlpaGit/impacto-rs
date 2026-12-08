//! Movies as `Game.exe` plays them (`PlayMovie` 0x47DB70, `MovieMain` 0x47DFC0): the flags
//! and words the scripts follow, the host's player reporting through
//! [`Input::movie`](crate::Input::movie).

use crate::event::{VmEvent, pad};
use crate::sound::{NO_SOUND, SE_CHANNELS};
use crate::vars;
use crate::vm::{Ctx, Fault, Flow, Operands, Vm, word};

/// Slots of the movie table (0xDCF998); 33 to 37 are empty.
const MOVIE_SLOTS: i32 = 38;
const EMPTY_SLOTS: std::ops::RangeInclusive<i32> = 33..=37;

impl Vm {
    /// `PlayMovie`: the mode byte picks the channel (`mode / 20`); mode 99, the resume after a
    /// load, reads mode and view from two expressions. An empty slot only keeps the cancel
    /// operand. Unless flag 2488 keeps them, the effects stop; voices always do.
    pub(crate) fn play_movie<S, F>(
        &mut self,
        id: usize,
        o: &mut Operands,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let (mode, view) = match o.byte()? {
            99 => self.eval2(id, o)?,
            mode => (i32::from(mode), i32::from(o.byte()?)),
        };
        let (movie, cancel) = self.eval2(id, o)?;
        let channel =
            usize::try_from(mode / 20)
                .ok()
                .filter(|&c| c < 2)
                .ok_or(Fault::OutOfRange {
                    what: "movie channel of mode",
                    index: mode,
                })?;
        self.movie_cancel[channel] = cancel != 0;
        if !(0..MOVIE_SLOTS).contains(&movie) || EMPTY_SLOTS.contains(&movie) {
            return Ok(Flow::Next);
        }
        let w = 20 * channel;
        self.set_engine_flag(vars::SF_MOVIEPLAY + channel, true);
        self.set_engine_flag(vars::SF_MOVIEFL + channel, cancel != 0);
        self.globals[vars::SW_MOVIE_PLAYNO + w] = movie;
        self.globals[vars::SW_MOVIE_PLAYMODE + w] = mode;
        self.globals[vars::SW_MOVIE_PLAYVIEW + w] = view;
        self.globals[vars::SW_MOVIE_LOADNO + w] = 0xFFFF;
        // 0x47DDB5: the effect channels stop dead unless flag 2488 keeps them (the overlay
        // movies), their requests and words cleared (0x47DDE6); the voices always.
        let effects = !self.engine_flag(vars::SF_MOVIEKEEPSE);
        if effects {
            self.se_requests = [NO_SOUND; SE_CHANNELS];
            for ch in 0..SE_CHANNELS {
                self.globals[vars::SW_SEREQNO + ch] = 0xFFFF;
            }
        }
        (ctx.events)(VmEvent::SoundCut { effects });
        self.set_engine_flag(vars::SF_MOVIE_DRAWWAIT + channel, true);
        self.set_engine_flag(vars::SF_MOVIECANCEL + channel, false);
        self.movie_channel = Some(channel);
        self.movie_shown = false;
        // Before the first decoded frame, `Game.exe` 0x42F0A0 returns 0 and 0x42EBB0 returns
        // 0x7FFFFFFF; clear any previous movie's counts immediately so scripts never read stale
        // totals.
        self.globals[vars::SW_MOVIEFRAME] = 0;
        self.globals[vars::SW_MOVIETOTALFRAME] = i32::MAX;
        (ctx.events)(VmEvent::Movie {
            id: movie,
            // Modes in use are below 40, views below 11.
            mode: mode as u8,
            view: view as u8,
            cancelable: cancel != 0,
        });
        Ok(Flow::Block)
    }

    /// `MovieMain`: 0 waits for the end, 1 answers whether it plays, 2 stops, 3 cleans up
    /// once it ended; 20 to 23 the same on channel 1. While 0 and 3 run, a cancelable movie
    /// ends on logical button 14 (A or B by default) or a click (0x47E157).
    pub(crate) fn movie_main<S, F>(
        &mut self,
        id: usize,
        o: &mut Operands,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let kind = o.byte()?;
        let channel = usize::from(kind >= 20);
        let mut flow = Flow::Next;
        if matches!(kind, 0 | 3 | 20 | 23)
            && self.movie_cancel[channel]
            && (self.input.pressed & pad::CUSTOM[14] != 0 || self.input.mouse_pressed != 0)
        {
            self.set_engine_flag(vars::SF_MOVIEPLAY + channel, false);
            self.set_engine_flag(vars::SF_MOVIECANCEL + channel, true);
            flow = Flow::Block;
        }
        let playing = self.engine_flag(vars::SF_MOVIEPLAY + channel);
        match kind {
            0 | 20 if playing => return Ok(Flow::Retry),
            0 | 3 | 20 | 23 if !playing => self.end_movie(channel, ctx),
            1 | 21 => self.threads[id].words[word::SCR_PARAM] = i32::from(playing),
            2 | 22 => {
                self.set_engine_flag(vars::SF_MOVIEPLAY + channel, false);
                self.end_movie(channel, ctx);
            }
            _ => {}
        }
        Ok(flow)
    }

    /// Closes the player and forgets the movie (0x47E118, 0x47E258).
    fn end_movie<S, F>(&mut self, channel: usize, ctx: &mut Ctx<S, F>)
    where
        F: FnMut(VmEvent<'_>),
    {
        if self.movie_channel == Some(channel) {
            self.movie_channel = None;
            (ctx.events)(VmEvent::MovieStop);
        }
        if channel == 0 {
            self.set_engine_flag(vars::SF_MOVIELOADPLAYFL, false);
        }
        self.globals[vars::SW_MOVIE_PLAYNO + 20 * channel] = 0xFFFF;
        self.globals[vars::SW_MOVIE_LOADNO + 20 * channel] = 0xFFFF;
    }
}
