//! `sg0`: inspect and extract the game data of STEINS;GATE 0 (Steam).
//!
//! ```text
//! sg0 list <archive.mpk>
//! sg0 extract <archive.mpk> <out-dir> [file-name...]
//! sg0 verify <USRDIR>
//! ```

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use impacto_io::{Compression, MpkArchive};

type Archive = MpkArchive<BufReader<File>>;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["list", archive] => list(Path::new(archive)),
        ["extract", archive, out, names @ ..] => extract(Path::new(archive), Path::new(out), names),
        ["verify", dir] => verify(Path::new(dir)),
        _ => bail!(
            "usage:\n  sg0 list <archive.mpk>\n  sg0 extract <archive.mpk> <out-dir> [file-name...]\n  sg0 verify <USRDIR>"
        ),
    }
}

fn open(path: &Path) -> Result<Archive> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    MpkArchive::open(BufReader::new(file))
        .with_context(|| format!("invalid archive {}", path.display()))
}

fn list(path: &Path) -> Result<()> {
    let mpk = open(path)?;
    let mut out = io::stdout().lock();
    writeln!(out, "{:>6}  {:<5}  {:>12}  name", "id", "comp", "size")?;
    for entry in mpk.entries() {
        let compression = match entry.compression {
            Compression::None => "none".to_owned(),
            Compression::Zlib => "zlib".to_owned(),
            Compression::Unknown(raw) => format!("?{raw}"),
        };
        writeln!(
            out,
            "{:>6}  {:<5}  {:>12}  {}",
            entry.id.0, compression, entry.size, entry.name
        )?;
    }
    writeln!(out, "{} files", mpk.entries().len())?;
    Ok(())
}

fn extract(path: &Path, out_dir: &Path, names: &[&str]) -> Result<()> {
    let mut mpk = open(path)?;
    let indices: Vec<usize> = if names.is_empty() {
        (0..mpk.entries().len()).collect()
    } else {
        names
            .iter()
            .map(|name| {
                mpk.find_by_name(name)
                    .with_context(|| format!("no file named {name:?} in the archive"))
            })
            .collect::<Result<_>>()?
    };
    for index in indices {
        let target = safe_join(out_dir, &mpk.entries()[index].name)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = BufWriter::new(
            File::create(&target).with_context(|| format!("cannot create {}", target.display()))?,
        );
        io::copy(&mut mpk.open_entry(index)?, &mut file)
            .with_context(|| format!("cannot extract {}", target.display()))?;
        file.flush()?;
    }
    Ok(())
}

/// Archive names come from game data: refuse anything that would escape `out_dir`.
fn safe_join(out_dir: &Path, name: &str) -> Result<PathBuf> {
    let relative = Path::new(name);
    if name.is_empty()
        || !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        bail!("refusing to extract {name:?}: not a plain relative path");
    }
    Ok(out_dir.join(relative))
}

/// Decompresses every file of every archive and checks its size; prints the file types
/// found, which tell what the port has to decode.
fn verify(dir: &Path) -> Result<()> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<_>>()?;
    paths.retain(|p| {
        p.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mpk"))
    });
    paths.sort();
    if paths.is_empty() {
        bail!("no .mpk archive in {}", dir.display());
    }

    let mut out = io::stdout().lock();
    for path in &paths {
        let mut mpk = open(path)?;
        let mut types: BTreeMap<String, usize> = BTreeMap::new();
        let mut bytes = 0u64;
        for index in 0..mpk.entries().len() {
            let name = &mpk.entries()[index].name;
            let ext = Path::new(name).extension().map_or_else(
                || "(none)".to_owned(),
                |e| e.to_string_lossy().to_lowercase(),
            );
            *types.entry(ext).or_default() += 1;
            let mut reader = mpk.open_entry(index)?;
            bytes += io::copy(&mut reader, &mut io::sink())
                .with_context(|| format!("{}: entry {index}", path.display()))?;
        }
        let file_name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let summary: Vec<String> = types.iter().map(|(ext, n)| format!("{n} {ext}")).collect();
        writeln!(
            out,
            "{file_name:<14} ok  {:>6} files  {:>6} MB  {}",
            mpk.entries().len(),
            bytes / 1_000_000,
            summary.join(", ")
        )?;
    }
    Ok(())
}
