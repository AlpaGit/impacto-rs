//! The backlog's lines as `Game.exe` keeps them (0x468230 for a line, 0x468620 for a
//! choice picked): laid out in format 9 as they enter, in a ring of 400 lines whose glyphs
//! share a pool of 50,000; the oldest lines leave to make room.
//!
//! The VM reports them inside its frame, where the layout cannot read the VM's formats: the
//! scene copies them into a [`BacklogQueue`], laid out once the frame is over. A line that
//! enters in the frame the backlog opens shows from its next opening.

use std::collections::VecDeque;
use std::ops::Range;

use impacto_vm::{Vm, VmEvent};
use sg0_menus::backlog::{BacklogData, BacklogGlyph, LineVoice, MAX_ENTRIES};

use crate::extra_voices::ExtraVoices;
use crate::message_layout::{Format, Layout, TextVars};

/// Glyphs the lines share (`Game.exe` 0x468230).
const GLYPHS: usize = 50_000;
/// `SetMesModeFormat`'s format for the backlog.
const FORMAT: usize = 9;
/// Word of the format that spaces the lines (`Game.exe` 0x17712B2).
const GAP_WORD: usize = 21;
/// Where a line jumps back to: the VM leaves the jump out, as on PC it only ever holds
/// 0xFFFF (`Game.exe` 0xDCBF84).
const NO_JUMP: u32 = 0xFFFF;

/// A line in the ring.
#[derive(Debug, Clone, Copy)]
struct Line {
    /// Its first glyph, counted from the first glyph ever added.
    start: u64,
    count: usize,
    height: i32,
    voice: Option<LineVoice>,
}

/// What a queued entry is.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Line(Option<LineVoice>),
    Choice,
}

/// The lines the VM reported during a frame, copied out of its scripts.
#[derive(Debug, Default)]
pub struct BacklogQueue {
    bytes: Vec<u8>,
    entries: Vec<(Range<usize>, Kind)>,
}

impl BacklogQueue {
    /// Keeps a line or a choice the VM adds to the backlog, attaching an extra voice when
    /// the line had no original voice and `extra_voices` maps `(script, line)`.
    pub fn push(&mut self, event: &VmEvent<'_>, extra_voices: &ExtraVoices) {
        let (text, kind) = match event {
            VmEvent::Backlog {
                script,
                line,
                text,
                voice,
                character,
            } => {
                // No voice: -1 in the game; a speaker is 0 to 31.
                let voice = match (
                    voice.and_then(|v| u32::try_from(v).ok()),
                    u32::try_from(*character),
                ) {
                    (Some(voice), Ok(character)) => Some(LineVoice {
                        voice,
                        character: Some(character),
                    }),
                    _ => extra_voices.lookup(script.0, *line).map(|extra| LineVoice {
                        voice: extra.file_id.0,
                        character: u32::try_from(extra.speaker).ok(),
                    }),
                };
                (text, Kind::Line(voice))
            }
            VmEvent::BacklogChoice { text } => (text, Kind::Choice),
            _ => return,
        };
        let start = self.bytes.len();
        self.bytes.extend_from_slice(text.as_bytes());
        self.entries.push((start..self.bytes.len(), kind));
    }
}

/// The game's backlog, which the backlog screen reads ([`BacklogData`]).
pub struct BacklogLines {
    lines: VecDeque<Line>,
    pool: VecDeque<BacklogGlyph>,
    /// Glyphs gone from the front of the pool: a line's place there is its start minus
    /// this.
    dropped: u64,
    gap: i32,
    layout: Layout,
}

impl Default for BacklogLines {
    fn default() -> Self {
        Self {
            // The game's fixed ring and pool, allocated once.
            lines: VecDeque::with_capacity(MAX_ENTRIES),
            pool: VecDeque::with_capacity(GLYPHS),
            dropped: 0,
            gap: 0,
            layout: Layout::default(),
        }
    }
}

impl BacklogLines {
    /// Lays out what `queue` holds and adds it, oldest first.
    pub fn take(&mut self, vm: &Vm, queue: &mut BacklogQueue) {
        if queue.entries.is_empty() {
            return;
        }
        match vm.mes_format(FORMAT) {
            Some(&words) => {
                let mut vars = Globals(vm);
                for (range, kind) in queue.entries.drain(..) {
                    let text = &queue.bytes[range];
                    self.add(text, kind, &Format(words), vm.ng_moji(), &mut vars);
                }
            }
            None => {
                tracing::warn!("backlog lines before their format: left out");
                queue.entries.clear();
            }
        }
        queue.bytes.clear();
    }

    /// `Game.exe` 0x468230 and 0x468620: lays a line or a choice out in `format` and adds
    /// it to the ring.
    fn add(
        &mut self,
        text: &[u8],
        kind: Kind,
        format: &Format,
        ng: (&[u16], &[u16]),
        vars: &mut impl TextVars,
    ) {
        self.gap = i32::from(format.0[GAP_WORD]);
        let voice = match kind {
            Kind::Line(voice) => {
                self.layout.backlog_line(text, format, ng, vars);
                voice
            }
            Kind::Choice => {
                self.layout.backlog_choice(text, format, ng, vars);
                None
            }
        };
        let count = self.layout.entries().len();
        if self.lines.len() == MAX_ENTRIES {
            self.drop_oldest();
        }
        while self.pool.len() + count > GLYPHS && !self.lines.is_empty() {
            self.drop_oldest();
        }
        let start = self.dropped + self.pool.len() as u64;
        self.pool
            .extend(self.layout.entries().iter().map(|e| e.screen_glyph()));
        self.lines.push_back(Line {
            start,
            count,
            height: self.layout.height as i32,
            voice,
        });
    }

    fn drop_oldest(&mut self) {
        if let Some(line) = self.lines.pop_front() {
            self.pool.drain(..line.count);
            self.dropped += line.count as u64;
        }
    }
}

impl BacklogData for BacklogLines {
    fn len(&self) -> usize {
        self.lines.len()
    }

    fn height(&self, i: usize) -> i32 {
        self.lines[i].height
    }

    fn glyph_count(&self, i: usize) -> usize {
        self.lines[i].count
    }

    fn glyph(&self, i: usize, g: usize) -> BacklogGlyph {
        let line = self.lines[i];
        // INVARIANT: a line's glyphs stay in the pool while it is in the ring.
        self.pool[(line.start - self.dropped) as usize + g]
    }

    fn voice(&self, i: usize) -> Option<LineVoice> {
        self.lines[i].voice
    }

    fn jump(&self, _: usize) -> u32 {
        NO_JUMP
    }

    fn gap(&self) -> i32 {
        self.gap
    }
}

/// The script memory a backlog line reads: its numbers. Colour codes keep the line's
/// colour in the backlog, so none is evaluated.
struct Globals<'a>(&'a Vm);

impl TextVars for Globals<'_> {
    fn eval(&mut self, _: &[u8], _: usize) -> i32 {
        0
    }

    fn global(&self, index: usize) -> i32 {
        // A word past the scripts' memory, which the game would read anyway: 0.
        self.0.global(index).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `_system.scx`'s format 9 (label 102).
    const BACKLOG: Format = Format([
        2,
        1,
        162,
        84,
        2,
        924,
        0,
        -54i16 as u16,
        28,
        28,
        924,
        0,
        924,
        586,
        32,
        32,
        14,
        14,
        2,
        2,
        0,
        20,
        0,
        0,
    ]);

    struct NoVars;

    impl TextVars for NoVars {
        fn eval(&mut self, _: &[u8], _: usize) -> i32 {
            0
        }

        fn global(&self, _: usize) -> i32 {
            0
        }
    }

    /// A line of `n` glyphs, all glyph `g`.
    fn line(g: u8, n: usize) -> Vec<u8> {
        let mut bytes: Vec<u8> = std::iter::repeat_n([0x80, g], n).flatten().collect();
        bytes.push(0xFF);
        bytes
    }

    fn add(lines: &mut BacklogLines, text: &[u8], voice: Option<LineVoice>) {
        lines.add(text, Kind::Line(voice), &BACKLOG, (&[], &[]), &mut NoVars);
    }

    fn code(lines: &BacklogLines, i: usize) -> u16 {
        match lines.glyph(i, 0) {
            BacklogGlyph::Glyph { code, .. } => code,
            BacklogGlyph::Marker(m) => m | 0x8000,
        }
    }

    #[test]
    fn the_ring_keeps_the_newest_400_lines() {
        let mut lines = BacklogLines::default();
        for n in 0..=400u32 {
            let voice = LineVoice {
                voice: n,
                character: Some(1),
            };
            add(&mut lines, &line(0x10 + (n % 2) as u8, 3), Some(voice));
        }
        assert_eq!(lines.len(), 400);
        // The first line left: the oldest now is the second, with its glyphs and voice.
        assert_eq!(lines.voice(0).map(|v| v.voice), Some(1));
        assert_eq!(code(&lines, 0), 0x11);
        assert_eq!(lines.glyph_count(399), 3);
        assert_eq!(lines.gap(), 20);
    }

    #[test]
    fn lines_leave_to_keep_the_glyphs_under_50000() {
        let mut lines = BacklogLines::default();
        // 26 lines of 2000 glyphs: the first leaves for the last.
        for g in 0..26u8 {
            add(&mut lines, &line(0x10 + g, 2000), None);
        }
        assert_eq!(lines.len(), 25);
        assert_eq!(code(&lines, 0), 0x11);
        assert_eq!(code(&lines, 24), 0x10 + 25);
    }

    #[test]
    fn queue_attaches_extra_voices_only_to_unvoiced_backlog_lines() {
        let extra = ExtraVoices::parse(
            "sg0-extra-voices 1\n16\t5\t20001\t-1\n16\t6\t20002\t3\n16\t7\t20003\t2\n",
        )
        .unwrap();
        let text = [0x80, 0x10, 0xFF];
        let mut queue = BacklogQueue::default();
        // Unvoiced narration line -> narrator extra voice (character: None).
        queue.push(
            &VmEvent::Backlog {
                script: impacto_vm::ScriptId(16),
                line: 5,
                text: impacto_vm::Text::new(&text),
                voice: None,
                character: 0,
            },
            &extra,
        );
        // Unvoiced named dialogue -> character extra voice (character: Some(3)).
        queue.push(
            &VmEvent::Backlog {
                script: impacto_vm::ScriptId(16),
                line: 6,
                text: impacto_vm::Text::new(&text),
                voice: None,
                character: 0,
            },
            &extra,
        );
        // Originally voiced line -> keeps original voice 42 and character 1.
        queue.push(
            &VmEvent::Backlog {
                script: impacto_vm::ScriptId(16),
                line: 7,
                text: impacto_vm::Text::new(&text),
                voice: Some(42),
                character: 1,
            },
            &extra,
        );
        assert_eq!(queue.entries.len(), 3);
        assert!(matches!(
            queue.entries[0].1,
            Kind::Line(Some(LineVoice {
                voice: 20_001,
                character: None,
            }))
        ));
        assert!(matches!(
            queue.entries[1].1,
            Kind::Line(Some(LineVoice {
                voice: 20_002,
                character: Some(3),
            }))
        ));
        assert!(matches!(
            queue.entries[2].1,
            Kind::Line(Some(LineVoice {
                voice: 42,
                character: Some(1),
            }))
        ));
    }
}
