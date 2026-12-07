//! `sg0-script`: run the SC3 scripts of STEINS;GATE 0 without a window, or disassemble them.

mod archive;
mod check;
mod disasm;
mod movies;
mod run;

use std::path::Path;

use anyhow::{Context, Result, bail};
use tracing::level_filters::LevelFilter;

const USAGE: &str = "usage:
  sg0-script <USRDIR> [--lines N] [--seed N] [-v|-vv]
      play from the start script as a player who picks the first choice, print the lines
  sg0-script disasm <USRDIR> <script> [label]
      disassemble a script, given by file name (with or without .scx) or id
  sg0-script check <USRDIR> [--show <instruction>]
      decode every label of every script; list the uses of an instruction";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["check", dir] => check::run(Path::new(dir), None),
        ["check", dir, "--show", op] => check::run(Path::new(dir), Some(op)),
        ["disasm", dir, script] => disasm::run(Path::new(dir), script, None),
        ["disasm", dir, script, label] => {
            let label = label
                .parse()
                .with_context(|| format!("bad label {label:?}"))?;
            disasm::run(Path::new(dir), script, Some(label))
        }
        [dir, rest @ ..] if !dir.starts_with('-') => play(Path::new(dir), rest),
        _ => bail!("{USAGE}"),
    }
}

fn play(dir: &Path, args: &[&str]) -> Result<()> {
    let mut options = run::Options { lines: 40, seed: 1 };
    let mut level = LevelFilter::WARN;
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        match arg {
            "--lines" => options.lines = value(args.next(), arg)?,
            "--seed" => options.seed = value(args.next(), arg)?,
            "-v" => level = LevelFilter::INFO,
            "-vv" => level = LevelFilter::DEBUG,
            "-vvv" => level = LevelFilter::TRACE,
            _ => bail!("unknown option {arg:?}\n{USAGE}"),
        }
    }
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .init();
    run::run(dir, &options)
}

fn value<T: std::str::FromStr>(arg: Option<&&str>, name: &str) -> Result<T> {
    arg.and_then(|a| a.parse().ok())
        .with_context(|| format!("{name} needs a number"))
}
