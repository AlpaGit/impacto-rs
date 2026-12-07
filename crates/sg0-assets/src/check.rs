//! `sg0-assets check <USRDIR>`: decodes every image, sprite and sound of the game.

use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use impacto_assets::{
    BcFormat, CharaLayout, Dds, Expression, RgbaImage, StateId, TILE_SIZE, VorbisStream,
    decode_png_into,
};

use crate::{Archive, open, read_into};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Png,
    Dds,
    Ogg,
}

const ARCHIVES: [(&str, Kind); 8] = [
    ("bg.mpk", Kind::Png),
    ("mask.mpk", Kind::Png),
    ("chara.mpk", Kind::Png),
    ("system.mpk", Kind::Dds),
    ("manual.mpk", Kind::Dds),
    ("bgm.mpk", Kind::Ogg),
    ("se.mpk", Kind::Ogg),
    ("voice.mpk", Kind::Ogg),
];

/// Frames compared between a linear decode and a decode after a seek.
const PROBE_FRAMES: usize = 256;
/// Error messages kept per archive for the report.
const ERRORS_SHOWN: usize = 10;

struct Job {
    archive: usize,
    entry: usize,
    /// For a character sheet, the entry of its `.lay` file.
    layout: Option<usize>,
    size: u64,
}

#[derive(Default)]
struct Stats {
    files: u64,
    errors: Vec<String>,
    error_count: u64,
    bytes_in: u64,
    pixels: u64,
    frames: u64,
    seconds: f64,
    cpu: Duration,
    /// Part of `cpu` spent reading the archive, not decoding.
    read: Duration,
    slowest: (Duration, String),
    bc1: u64,
    bc3: u64,
    mipmapped: u64,
    layouts: u64,
    faces: u64,
    expressions: u64,
    compose: Duration,
    opacity_files: u64,
    opaque_tiles: u64,
    opaque_mismatches: u64,
    other_states: BTreeMap<u32, u64>,
    loops: u64,
    /// Track length minus `LOOPLENGTH`, and how many files have that difference.
    loop_length_gap: BTreeMap<i64, u64>,
    seeks_checked: u64,
}

impl Stats {
    fn merge(&mut self, other: Self) {
        self.files += other.files;
        self.error_count += other.error_count;
        let room = ERRORS_SHOWN.saturating_sub(self.errors.len());
        self.errors.extend(other.errors.into_iter().take(room));
        self.bytes_in += other.bytes_in;
        self.pixels += other.pixels;
        self.frames += other.frames;
        self.seconds += other.seconds;
        self.cpu += other.cpu;
        self.read += other.read;
        if other.slowest.0 > self.slowest.0 {
            self.slowest = other.slowest;
        }
        self.bc1 += other.bc1;
        self.bc3 += other.bc3;
        self.mipmapped += other.mipmapped;
        self.layouts += other.layouts;
        self.faces += other.faces;
        self.expressions += other.expressions;
        self.compose += other.compose;
        self.opacity_files += other.opacity_files;
        self.opaque_tiles += other.opaque_tiles;
        self.opaque_mismatches += other.opaque_mismatches;
        for (id, count) in other.other_states {
            *self.other_states.entry(id).or_default() += count;
        }
        self.loops += other.loops;
        for (gap, count) in other.loop_length_gap {
            *self.loop_length_gap.entry(gap).or_default() += count;
        }
        self.seeks_checked += other.seeks_checked;
    }
}

/// Buffers one thread reuses from file to file.
struct Worker<'d> {
    dir: &'d Path,
    archives: Vec<Option<Archive>>,
    data: Vec<u8>,
    lay: Vec<u8>,
    image: RgbaImage,
    composed: RgbaImage,
    probe: Vec<f32>,
    stats: Vec<Stats>,
}

/// Checks every file of `dir` on `threads` threads (all cores when `None`).
pub fn run(dir: &Path, threads: Option<usize>) -> Result<()> {
    let threads = threads.unwrap_or_else(|| thread::available_parallelism().map_or(1, usize::from));
    let mut out = std::io::stdout().lock();
    writeln!(out, "checking {} with {threads} threads", dir.display())?;

    let (images, audio) = list_jobs(dir)?;
    let total = Instant::now();
    let mut stats: Vec<Stats> = ARCHIVES.iter().map(|_| Stats::default()).collect();
    for (phase, jobs) in [("images", images), ("audio", audio)] {
        let start = Instant::now();
        for (merged, part) in stats.iter_mut().zip(run_jobs(dir, &jobs, threads)) {
            merged.merge(part);
        }
        writeln!(
            out,
            "{phase}: {} files in {:.2?} wall time",
            jobs.len(),
            start.elapsed()
        )?;
    }
    let wall = total.elapsed();

    let mut failed = 0;
    for ((name, kind), stats) in ARCHIVES.iter().zip(&stats) {
        failed += stats.error_count;
        report(&mut out, name, *kind, stats)?;
    }
    writeln!(out, "\ntotal: {failed} errors, {wall:.2?} wall time")?;
    if failed > 0 {
        bail!("{failed} files failed to decode");
    }
    Ok(())
}

/// Lists the files to decode, largest first so that threads finish together.
fn list_jobs(dir: &Path) -> Result<(Vec<Job>, Vec<Job>)> {
    let (mut images, mut audio) = (Vec::new(), Vec::new());
    for (archive, (name, kind)) in ARCHIVES.iter().enumerate() {
        let mpk = open(&dir.join(name))?;
        for (entry, file) in mpk.entries().iter().enumerate() {
            let extension = match kind {
                Kind::Png => ".png",
                Kind::Dds => ".dds",
                Kind::Ogg => ".ogg",
            };
            if *name == "chara.mpk" && file.name.ends_with("_.lay") {
                let sheet = file.name.replace("_.lay", ".png");
                if mpk.find_by_name(&sheet).is_none() {
                    bail!("{} has no sheet {sheet}", file.name);
                }
                continue;
            }
            if !file.name.ends_with(extension) {
                if *name != "system.mpk" || file.name != "wavtable.dat" {
                    tracing::warn!("{name}: skipping unexpected file {}", file.name);
                }
                continue;
            }
            let layout = (*name == "chara.mpk")
                .then(|| mpk.find_by_name(&file.name.replace(".png", "_.lay")))
                .flatten();
            let job = Job {
                archive,
                entry,
                layout,
                size: file.size,
            };
            match kind {
                Kind::Ogg => audio.push(job),
                Kind::Png | Kind::Dds => images.push(job),
            }
        }
    }
    images.sort_by_key(|job| std::cmp::Reverse(job.size));
    audio.sort_by_key(|job| std::cmp::Reverse(job.size));
    Ok((images, audio))
}

fn run_jobs(dir: &Path, jobs: &[Job], threads: usize) -> Vec<Stats> {
    let next = AtomicUsize::new(0);
    let parts: Vec<Vec<Stats>> = thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut worker = Worker::new(dir);
                    while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                        worker.run(job);
                    }
                    worker.stats
                })
            })
            .collect();
        workers
            .into_iter()
            .filter_map(|worker| match worker.join() {
                Ok(stats) => Some(stats),
                Err(_) => {
                    tracing::error!("a checking thread panicked");
                    None
                }
            })
            .collect()
    });
    let mut merged: Vec<Stats> = ARCHIVES.iter().map(|_| Stats::default()).collect();
    for part in parts {
        for (merged, stats) in merged.iter_mut().zip(part) {
            merged.merge(stats);
        }
    }
    merged
}

impl<'d> Worker<'d> {
    fn new(dir: &'d Path) -> Self {
        Self {
            dir,
            archives: ARCHIVES.iter().map(|_| None).collect(),
            data: Vec::new(),
            lay: Vec::new(),
            image: RgbaImage::new(),
            composed: RgbaImage::new(),
            probe: Vec::new(),
            stats: ARCHIVES.iter().map(|_| Stats::default()).collect(),
        }
    }

    fn run(&mut self, job: &Job) {
        let (archive_name, kind) = ARCHIVES[job.archive];
        let start = Instant::now();
        let result = self.decode(job, kind);
        let elapsed = start.elapsed();
        let name = self.archives[job.archive]
            .as_ref()
            .map_or("", |mpk| mpk.entries()[job.entry].name.as_str());
        let stats = &mut self.stats[job.archive];
        stats.files += 1;
        stats.bytes_in += job.size;
        stats.cpu += elapsed;
        if elapsed > stats.slowest.0 {
            // Owned: the report outlives the worker's archives.
            stats.slowest = (elapsed, name.to_owned());
        }
        if let Err(err) = result {
            tracing::error!("{archive_name}/{name}: {err:#}");
            stats.error_count += 1;
            if stats.errors.len() < ERRORS_SHOWN {
                stats.errors.push(format!("{name}: {err:#}"));
            }
        }
    }

    fn decode(&mut self, job: &Job, kind: Kind) -> Result<()> {
        let mpk = match &mut self.archives[job.archive] {
            Some(mpk) => mpk,
            slot => slot.insert(open(&self.dir.join(ARCHIVES[job.archive].0))?),
        };
        let start = Instant::now();
        read_into(mpk, job.entry, &mut self.data)?;
        if let Some(layout) = job.layout {
            read_into(mpk, layout, &mut self.lay)?;
        }
        let stats = &mut self.stats[job.archive];
        stats.read += start.elapsed();
        match kind {
            Kind::Png => {
                decode_png_into(&self.data, &mut self.image)?;
                stats.pixels += u64::from(self.image.width()) * u64::from(self.image.height());
                if job.layout.is_some() {
                    check_layout(&self.lay, &self.image, &mut self.composed, stats)?;
                }
            }
            Kind::Dds => {
                let dds = Dds::parse(&self.data)?;
                match dds.format() {
                    BcFormat::Bc1 => stats.bc1 += 1,
                    BcFormat::Bc3 => stats.bc3 += 1,
                }
                if dds.mip_count() > 1 {
                    stats.mipmapped += 1;
                }
                dds.decode_into(&mut self.image)?;
                stats.pixels += u64::from(self.image.width()) * u64::from(self.image.height());
            }
            Kind::Ogg => {
                let check_start = ARCHIVES[job.archive].0 == "bgm.mpk";
                check_audio(&self.data, check_start, &mut self.probe, stats)?;
            }
        }
        Ok(())
    }
}

/// Parses a layout, composes every face with every mouth frame, and checks the opacity flags
/// against the sheet's pixels.
fn check_layout(
    data: &[u8],
    sheet: &RgbaImage,
    composed: &mut RgbaImage,
    stats: &mut Stats,
) -> Result<()> {
    let layout = CharaLayout::parse(data)?;
    stats.layouts += 1;
    for (id, _) in layout.states() {
        let kind = id.0 >> 28;
        if id != StateId::BASE && kind != 2 && kind != 4 {
            *stats.other_states.entry(id.0 & 0xffff_ff00).or_default() += 1;
        }
    }
    for face in layout.faces() {
        stats.faces += 1;
        for mouth in 0..3 {
            let expression = Expression { face, mouth };
            if mouth > 0 && layout.state(StateId::mouth(face, mouth)).is_none() {
                continue;
            }
            let start = Instant::now();
            layout.compose(sheet, expression, composed)?;
            stats.compose += start.elapsed();
            stats.expressions += 1;
        }
    }
    if layout.has_opacity_flags() {
        stats.opacity_files += 1;
    }
    let width = sheet.width() as usize;
    for tile in layout.tiles().iter().filter(|tile| tile.opaque) {
        stats.opaque_tiles += 1;
        let size = TILE_SIZE as usize;
        let opaque = (0..size).all(|row| {
            let start = ((tile.v as usize + row) * width + tile.u as usize) * 4;
            sheet.pixels()[start..start + size * 4]
                .chunks_exact(4)
                .all(|pixel| pixel[3] == 255)
        });
        if !opaque {
            stats.opaque_mismatches += 1;
        }
    }
    Ok(())
}

/// Decodes a whole stream, checks its length and loop point, and checks that seeking to the
/// loop point (and to the start, with `check_start`) gives the same samples as a linear decode.
fn check_audio(
    data: &[u8],
    check_start: bool,
    probe: &mut Vec<f32>,
    stats: &mut Stats,
) -> Result<()> {
    let mut stream = VorbisStream::new(Cursor::new(data))?;
    let info = *stream.info();
    let channels = usize::from(info.channels);
    let loop_start = info.loop_start.filter(|&start| start > 0);
    let window = PROBE_FRAMES * channels;
    probe.clear();
    probe.resize(window * 2, f32::NAN);
    let mut decoded = 0u64;
    while let Some(chunk) = stream.next_chunk()? {
        let frames = (chunk.len() / channels) as u64;
        if check_start {
            copy_window(&mut probe[..window], 0, chunk, decoded, channels);
        }
        if let Some(start) = loop_start {
            copy_window(&mut probe[window..], start, chunk, decoded, channels);
        }
        decoded += frames;
    }
    stats.frames += decoded;
    stats.seconds += decoded as f64 / f64::from(info.sample_rate);
    if info.frames != Some(decoded) {
        bail!(
            "decoded {decoded} frames, the stream announces {:?}",
            info.frames
        );
    }
    if let Some(start) = info.loop_start {
        stats.loops += 1;
        if start >= decoded {
            bail!("loop start {start} is past the end ({decoded} frames)");
        }
        if let Some(length) = info.loop_length {
            let gap = i64::try_from(decoded)? - i64::try_from(length)?;
            *stats.loop_length_gap.entry(gap).or_default() += 1;
        }
    }

    let targets = [
        (check_start, 0u64),
        (loop_start.is_some(), loop_start.unwrap_or(0)),
    ];
    for (slot, (wanted, target)) in targets.into_iter().enumerate() {
        if !wanted {
            continue;
        }
        stream.seek(target)?;
        let expected = &probe[slot * window..(slot + 1) * window];
        let mut at = 0;
        while at < window {
            let chunk = stream
                .next_chunk()?
                .ok_or_else(|| anyhow!("stream ends right after seeking to {target}"))?;
            let take = chunk.len().min(window - at);
            let same = chunk[..take]
                .iter()
                .zip(&expected[at..at + take])
                .all(|(a, b)| a.to_bits() == b.to_bits() || b.is_nan());
            if !same {
                bail!("samples after seeking to frame {target} differ from a linear decode");
            }
            at += take;
        }
        stats.seeks_checked += 1;
    }
    Ok(())
}

/// Copies into `window` (frames `window_start..`) the part of `chunk` (frames `chunk_start..`)
/// that overlaps it.
fn copy_window(
    window: &mut [f32],
    window_start: u64,
    chunk: &[f32],
    chunk_start: u64,
    channels: usize,
) {
    let window_frames = (window.len() / channels) as u64;
    let chunk_frames = (chunk.len() / channels) as u64;
    let from = window_start.max(chunk_start);
    let to = (window_start + window_frames).min(chunk_start + chunk_frames);
    if from >= to {
        return;
    }
    // All three are below the window or chunk length, which are usize.
    let (len, dst, src) = (
        (to - from) as usize * channels,
        (from - window_start) as usize * channels,
        (from - chunk_start) as usize * channels,
    );
    window[dst..dst + len].copy_from_slice(&chunk[src..src + len]);
}

fn report(out: &mut impl Write, name: &str, kind: Kind, stats: &Stats) -> Result<()> {
    writeln!(
        out,
        "\n{name}: {} files, {} errors, {:.1} MB read",
        stats.files,
        stats.error_count,
        stats.bytes_in as f64 / 1e6
    )?;
    if stats.files == 0 {
        return Ok(());
    }
    let decoding = stats.cpu.saturating_sub(stats.read);
    let cpu = decoding.as_secs_f64();
    let per_file = decoding / u32::try_from(stats.files).context("too many files")?;
    writeln!(
        out,
        "  reading the archive: {:.2} s",
        stats.read.as_secs_f64()
    )?;
    match kind {
        Kind::Png | Kind::Dds => writeln!(
            out,
            "  {:.1} Mpixels decoded, decoding: {cpu:.2} s in total, {per_file:.2?} per file, {:.0} Mpixels/s per thread (layout checks included)",
            stats.pixels as f64 / 1e6,
            stats.pixels as f64 / 1e6 / cpu
        )?,
        Kind::Ogg => writeln!(
            out,
            "  {:.2} hours of audio ({} frames), decoding: {cpu:.2} s in total, {per_file:.2?} per file, {:.0}x real time per thread",
            stats.seconds / 3600.0,
            stats.frames,
            stats.seconds / cpu
        )?,
    }
    writeln!(
        out,
        "  slowest file, reading included: {} in {:.2?}",
        stats.slowest.1, stats.slowest.0
    )?;
    if kind == Kind::Dds {
        writeln!(
            out,
            "  BC1 (DXT1): {}, BC3 (DXT5): {}, with mipmaps: {}",
            stats.bc1, stats.bc3, stats.mipmapped
        )?;
    }
    if stats.layouts > 0 {
        writeln!(
            out,
            "  {} layouts, {} faces, {} expressions composed in {:.2?} each; {} files with opacity flags, {} tiles flagged opaque, {} of them with a transparent pixel",
            stats.layouts,
            stats.faces,
            stats.expressions,
            stats.compose
                / u32::try_from(stats.expressions.max(1)).context("too many expressions")?,
            stats.opacity_files,
            stats.opaque_tiles,
            stats.opaque_mismatches
        )?;
        for (id, count) in &stats.other_states {
            writeln!(out, "  other states {id:#010x}..: {count}")?;
        }
    }
    if kind == Kind::Ogg {
        writeln!(
            out,
            "  {} files with LOOPSTART, {} seeks checked against a linear decode",
            stats.loops, stats.seeks_checked
        )?;
        for (gap, count) in &stats.loop_length_gap {
            writeln!(out, "  length - LOOPLENGTH = {gap}: {count} files")?;
        }
    }
    for error in &stats.errors {
        writeln!(out, "  error: {error}")?;
    }
    Ok(())
}
