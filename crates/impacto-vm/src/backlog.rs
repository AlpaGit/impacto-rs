//! The backlog as `Game.exe` fills it (0x468230 for lines, 0x468620 for a picked choice):
//! a page's lines enter it when the page is committed, as its line ends and the page clears
//! or keeps it (0x46A0D0), or as choices close (`Select(2)`, 0x47D3D2); `SetRevMes` adds
//! one directly (0x47AA90). The line shown is not there yet. The host lays the entries out
//! and keeps the game's ring of 400.
//!
//! The game passes a jump with each entry (0xDCBF84 per page), which on PC only ever holds
//! 0xFFFF; it is left out.

use crate::event::VmEvent;
use crate::text::Text;
use crate::vm::{Ctx, Fault, Flow, Operands, StringRef, Vm};

/// Lines a page keeps before its commit (0x2ED0968: 0x50 bytes a page).
pub(crate) const KEPT_LINES: usize = 20;

/// While set, nothing enters the backlog (0x46A0E5); our name.
const SF_NOBACKLOG: usize = 2483;

/// A line waiting to enter the backlog: the page's own (0x2ED08F0, voice 0x2ED0918,
/// speaker 0x2ED0940) or a kept one (0x2ED0968, 0x2ED0CB0, 0x2ED0FD0).
#[derive(Clone, Copy, Default)]
pub(crate) struct BacklogLine {
    pub(crate) text: StringRef,
    pub(crate) voice: Option<i32>,
    pub(crate) character: i32,
}

impl Vm {
    /// Commits page `page`'s kept lines, then its own, to the backlog (0x46A0D0); none
    /// while flag 2483 is set or the page's bit 1 says so. The page keeps none after.
    pub(crate) fn commit_backlog<S, F>(&mut self, page: usize, ctx: &mut Ctx<S, F>)
    where
        F: FnMut(VmEvent<'_>),
    {
        let conf = self.globals[crate::vars::SW_MESWINDOWCONF0 + 10 * page];
        let off = conf & 2 != 0;
        self.commit_lines(page, off, ctx);
    }

    fn commit_lines<S, F>(&mut self, page: usize, off: bool, ctx: &mut Ctx<S, F>)
    where
        F: FnMut(VmEvent<'_>),
    {
        let p = &mut self.pages[page];
        let (kept, count, own) = (p.kept, usize::from(p.kept_len), p.line.take());
        p.kept_len = 0;
        if off || self.engine_flag(SF_NOBACKLOG) {
            return;
        }
        for line in kept[..count].iter().chain(own.iter()) {
            if let Some(text) = self.backlog_text(line.text) {
                (ctx.events)(VmEvent::Backlog {
                    script: line.text.script,
                    line: line.text.string,
                    text,
                    voice: line.voice,
                    character: if line.voice.is_some() {
                        line.character
                    } else {
                        0
                    },
                });
            }
        }
    }

    /// The page's line ends in a page that keeps its lines (format flag 1): it waits there
    /// for the next commit (0x47CB5A).
    pub(crate) fn keep_backlog_line(&mut self, page: usize) {
        let p = &mut self.pages[page];
        let Some(line) = p.line.take() else {
            return;
        };
        match p.kept.get_mut(usize::from(p.kept_len)) {
            Some(slot) => {
                *slot = line;
                p.kept_len += 1;
            }
            None => tracing::warn!(page, "a 21st kept line; the game would overflow"),
        }
    }

    /// `Select(2)` as the choices close (0x47D3D2): the page's lines, then the choice picked.
    pub(crate) fn commit_choice<S, F>(
        &mut self,
        page: usize,
        choice: StringRef,
        ctx: &mut Ctx<S, F>,
    ) where
        F: FnMut(VmEvent<'_>),
    {
        let off = self.engine_flag(SF_NOBACKLOG);
        self.commit_lines(page, off, ctx);
        if !off && let Some(text) = self.backlog_text(choice) {
            (ctx.events)(VmEvent::BacklogChoice { text });
        }
    }

    /// `SetRevMes` (0x47AA90): 0 a line, 1 a voiced line (voice and speaker first), 2 a
    /// choice; each marked read. SG0 uses 0 alone; type 3 (0x468420) is not ported.
    pub(crate) fn op_set_rev_mes<S, F>(
        &mut self,
        id: usize,
        o: &mut Operands,
        ctx: &mut Ctx<S, F>,
    ) -> Result<Flow, Fault>
    where
        F: FnMut(VmEvent<'_>),
    {
        let kind = o.byte()?;
        let (voice, character) = match kind {
            1 => self.eval2(id, o)?,
            0 | 2 => (-1, 0),
            _ => return Err(Fault::Unsupported(kind)),
        };
        let string = o.string()?;
        let item = self.string_ref(id, string)?;
        self.mark_line_read(item.script, string);
        if let Some(text) = self.backlog_text(item) {
            (ctx.events)(if kind == 2 {
                VmEvent::BacklogChoice { text }
            } else {
                VmEvent::Backlog {
                    script: item.script,
                    line: item.string,
                    text,
                    voice: (voice != -1).then_some(voice),
                    character: if voice != -1 { character } else { 0 },
                }
            });
        }
        Ok(Flow::Next)
    }

    /// The text of `item`, unless its script left the buffer since (the game would read
    /// what replaced it).
    fn backlog_text(&self, item: StringRef) -> Option<Text<'_>> {
        let buffer = &self.buffers[usize::from(item.buffer)];
        let bytes = buffer
            .script
            .as_ref()
            .filter(|_| buffer.id == Some(item.script))
            .and_then(|s| {
                s.string(item.string)
                    .and_then(|at| s.bytes().get(at as usize..))
            });
        if bytes.is_none() {
            tracing::warn!(buffer = item.buffer, "a backlog line's script was replaced");
        }
        bytes.map(Text::new)
    }
}
