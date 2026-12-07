//! Plays the game without a window, as a player who never stops: presses start on the title
//! screen, picks the first item of every menu, reads every line at once, skips movies to
//! their last frame and leaves auto mode on (phone messages go on by themselves). Prints the
//! lines.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use impacto_vm::vars::{TITLE_MAIN, TITLE_PRESS_TO_START};
use impacto_vm::{Input, MoviePosition, START_SCRIPT, Text, Vm, VmError, VmEvent, pad};

use crate::archive::Scripts;
use crate::movies::Movies;

/// Game time without a new line after which the run counts as stuck: 30 minutes.
const STALL_FRAMES: u64 = 60 * 60 * 30;
/// Game time without a new line after which the player taps fast forward, once: 10 s. Some
/// scenes wait for the player to answer the phone (`SkipWait` in `macrosys2.scx`), which
/// goes through the game's phone screens; this player has none, and fast forward is the
/// other way past that wait.
const TAP_SKIP_FRAMES: u64 = 60 * 10;

pub struct Options {
    pub lines: usize,
    pub seed: u32,
}

pub fn run(usrdir: &Path, options: &Options) -> Result<()> {
    let mut scripts = Scripts::open(usrdir)?;
    let mut vm =
        Vm::new(&mut scripts, START_SCRIPT, options.seed).context("cannot start the VM")?;
    let mut player = Player {
        out: io::stdout().lock(),
        movies: Movies::open(usrdir)?,
        next: Input::default(),
        text: String::new(),
        lines: 0,
        error: None,
    };
    let mut input = Input::default();
    let mut last_line_frame = 0u64;
    while player.lines < options.lines {
        player.next = Input {
            auto_mode: true,
            ..Input::default()
        };
        let result = vm.frame(&input, &mut scripts, &mut |event| player.react(event));
        if let Some(e) = player.error.take() {
            return Err(e);
        }
        result.map_err(|e| describe(e, &scripts))?;
        if player.next.advance {
            last_line_frame = vm.frame_count();
        }
        if vm.frame_count() - last_line_frame == TAP_SKIP_FRAMES {
            tracing::debug!(
                frame = vm.frame_count(),
                "nothing for 10 s: fast forward tapped"
            );
            player.next.skip = true;
        }
        if vm.frame_count() - last_line_frame > STALL_FRAMES {
            let mut threads = String::new();
            for (id, script, at) in vm.threads() {
                let name = script.map_or("?", |s| scripts.name(s));
                let _ = write!(threads, "\n  thread {id}: {name} at {at:#x}");
            }
            bail!(
                "no new line for {STALL_FRAMES} frames (frame {}); threads:{threads}",
                vm.frame_count()
            );
        }
        input = player.next;
    }
    tracing::info!(frames = vm.frame_count(), lines = player.lines, "stopped");
    Ok(())
}

struct Player<W> {
    out: W,
    movies: Movies,
    /// Input for the next frame, built from this frame's events.
    next: Input,
    /// Reused for every line: one allocation for the whole run.
    text: String,
    lines: usize,
    /// First error met in the event callback, which cannot return one.
    error: Option<anyhow::Error>,
}

impl<W: Write> Player<W> {
    fn react(&mut self, event: VmEvent<'_>) {
        if self.error.is_none() {
            if let Err(e) = self.handle(event) {
                self.error = Some(e);
            }
        }
    }

    /// Reacts to one event as the player would, printing what is to be read.
    fn handle(&mut self, event: VmEvent<'_>) -> Result<()> {
        match event {
            VmEvent::Line(line) => {
                let (name, body) = line.text.split_name()?;
                self.text.clear();
                if let Some(name) = name {
                    let _ = write!(self.text, "{}: ", name.display());
                }
                let _ = write!(self.text, "{}", body.display());
                writeln!(self.out, "{}", self.text.trim_end())?;
                self.lines += 1;
                self.next.advance = true;
            }
            VmEvent::Choices(choices) => {
                write_items(&mut self.out, "choice", choices)?;
                self.next.answer = Some(0);
            }
            VmEvent::SystemMessage { messages, choices } => {
                for m in messages {
                    writeln!(self.out, "[system] {}", m.display())?;
                }
                write_items(&mut self.out, "system choice", choices)?;
                if choices.is_empty() {
                    self.next.advance = true;
                } else {
                    self.next.answer = Some(0);
                }
            }
            VmEvent::TitleMenu { mode } => {
                if mode == TITLE_PRESS_TO_START {
                    self.next.pressed = pad::A;
                } else if mode == TITLE_MAIN {
                    // Item 0 of the title menu starts a new game.
                    self.next.answer = Some(0);
                }
                tracing::info!(mode, "title menu");
            }
            VmEvent::Movie { id, .. } => {
                let frames = self.movies.frames(id)?;
                tracing::info!(id, frames, "movie");
                self.next.movie = Some(MoviePosition {
                    frame: frames,
                    frames,
                });
            }
            other => tracing::debug!(event = ?other),
        }
        Ok(())
    }
}

fn write_items(out: &mut impl Write, what: &str, items: &[Text<'_>]) -> io::Result<()> {
    for (i, item) in items.iter().enumerate() {
        let picked = if i == 0 { "  <- picked" } else { "" };
        writeln!(out, "[{what} {}] {}{picked}", i + 1, item.display())?;
    }
    Ok(())
}

/// Adds the script's file name to a VM error.
fn describe(error: VmError, scripts: &Scripts) -> anyhow::Error {
    let script = match &error {
        VmError::Decode { script, .. }
        | VmError::Fault { script, .. }
        | VmError::Load { script, .. }
        | VmError::Runaway { script, .. } => Some(*script),
        VmError::EmptyBuffer { .. } => None,
    };
    match script {
        Some(s) => anyhow::Error::new(error).context(format!("in {}", scripts.name(s))),
        None => anyhow::Error::new(error),
    }
}
