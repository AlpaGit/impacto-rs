//! The conversion: arguments, the batch, and the Bink-to-FFmpeg pipe of each movie.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use sg0_movies::MovieId;

const USAGE: &str = "usage: sg0-movie-convert <game-dir> <pack-dir> [--ffmpeg <exe>] \
                     [--threads <n>] [--force] [movie...]";

struct Options {
    game: PathBuf,
    pack: PathBuf,
    ffmpeg: PathBuf,
    /// libx264 threads: the encode stays in the background of a computer in use.
    threads: u32,
    force: bool,
    movies: Vec<MovieId>,
}

fn parse_args() -> Result<Options> {
    let mut args = std::env::args().skip(1);
    let mut positional = Vec::new();
    let mut ffmpeg = PathBuf::from("ffmpeg");
    let mut threads = 8;
    let mut force = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ffmpeg" => ffmpeg = args.next().context(USAGE)?.into(),
            "--threads" => threads = args.next().context(USAGE)?.parse().context(USAGE)?,
            "--force" => force = true,
            _ if arg.starts_with("--") => bail!("unknown option {arg:?}\n{USAGE}"),
            _ => positional.push(arg),
        }
    }
    let mut positional = positional.into_iter();
    let (Some(game), Some(pack)) = (positional.next(), positional.next()) else {
        bail!("{USAGE}");
    };
    let mut movies: Vec<MovieId> = positional
        .map(|name| {
            MovieId::all()
                .find(|m| m.name().eq_ignore_ascii_case(&name) || name.parse() == Ok(m.get()))
                .with_context(|| format!("no movie {name:?} in the game's table"))
        })
        .collect::<Result<_>>()?;
    if movies.is_empty() {
        movies = MovieId::all().collect();
    }
    Ok(Options {
        game: game.into(),
        pack: pack.into(),
        ffmpeg,
        threads,
        force,
        movies,
    })
}

pub fn main() -> Result<()> {
    run(&parse_args()?)
}

fn run(options: &Options) -> Result<()> {
    let bink = crate::bink::Bink::load(&options.game)?;
    let dir = options.pack.join(sg0_movies::PACK_ARCHIVE);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let mut entries = crate::pack::read_index(&options.pack)?;
    let started = Instant::now();
    let mut out = std::io::stdout().lock();
    let (mut converted, mut bytes) = (0u32, 0u64);
    let mut written: Option<String> = None;
    for &id in &options.movies {
        let kept = entries
            .get(&id.get())
            .filter(|e| std::fs::metadata(dir.join(&e.file)).is_ok_and(|m| m.len() == e.size));
        if let Some(entry) = kept.filter(|_| !options.force) {
            writeln!(
                out,
                "{:<9} kept ({:.1} MB)",
                id.name(),
                entry.size as f64 / 1e6
            )?;
            continue;
        }
        let source = options
            .game
            .join("USRDIR/movie/1920x1080")
            .join(format!("{}.bk2", id.name()));
        let tmp = dir.join(format!("{}.part.mp4", id.name()));
        let clock = Instant::now();
        let result = encode::convert(&bink, id, &source, &tmp, options);
        if let Err(error) = result {
            // Best effort: the partial file has no use, and the next run starts over.
            let _ = std::fs::remove_file(&tmp);
            return Err(error.context(format!("cannot convert {}", source.display())));
        }
        // Named after the content, as every pack file: it never changes once published.
        let file = format!("{:032x}.mp4", crate::pack::hash_file(&tmp)?);
        let size = std::fs::metadata(&tmp)?.len();
        std::fs::rename(&tmp, dir.join(&file))
            .with_context(|| format!("cannot write {}", dir.join(&file).display()))?;
        let info = id.info();
        let format = if info.alpha {
            sg0_movies::FORMAT_MP4_ALPHA
        } else {
            sg0_movies::FORMAT_MP4
        };
        entries.insert(
            id.get(),
            crate::pack::Entry {
                size,
                format: format.to_owned(),
                file,
                name: format!("{}.bk2", id.name()),
            },
        );
        // After each movie: an interrupted run keeps the movies it finished. The index this
        // run wrote before is superseded; the one the run started from stays, for clients
        // that still hold the previous manifest.
        let index = crate::pack::write_index(&options.pack, &entries)?;
        if let Some(previous) = written
            .replace(index)
            .filter(|p| written.as_ref() != Some(p))
        {
            // Best effort: a leftover index only takes room.
            let _ = std::fs::remove_file(options.pack.join(previous));
        }
        let seconds = clock.elapsed().as_secs_f64();
        writeln!(
            out,
            "{:<9} {:>5} frames in {seconds:6.1} s ({:5.1} fps), {:6.1} MB",
            id.name(),
            info.frames,
            f64::from(info.frames) / seconds,
            size as f64 / 1e6
        )?;
        converted += 1;
        bytes += size;
    }
    let total: u64 = entries.values().map(|e| e.size).sum();
    writeln!(
        out,
        "{converted} converted ({:.1} MB) in {:.0} s; the pack holds {} movies, {:.1} MB",
        bytes as f64 / 1e6,
        started.elapsed().as_secs_f64(),
        entries.len(),
        total as f64 / 1e6
    )?;
    Ok(())
}

mod encode {
    use std::io::Write as _;
    use std::os::windows::process::CommandExt as _;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use anyhow::{Context, Result, ensure};
    use sg0_movies::MovieId;

    use super::Options;
    use crate::bink::Bink;

    /// Keeps the computer responsive while FFmpeg encodes.
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;

    /// BT.709, limited range, 4:2:0: what players assume for HD video.
    const TO_YUV: &str = "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p";
    /// Tags the frames, which the encoder writes into the stream; last, as `vstack` drops
    /// the tags of its inputs.
    const TAGS: &str = "setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709";

    /// Decodes `source` with Bink and pipes its frames to FFmpeg, which writes `out`.
    pub fn convert(
        bink: &Bink,
        id: MovieId,
        source: &Path,
        out: &Path,
        options: &Options,
    ) -> Result<()> {
        let info = id.info();
        let mut movie = bink.open(source)?;
        let header = (movie.frames(), movie.rate(), movie.alpha());
        ensure!(
            header == (info.frames, (info.rate, info.rate_div), info.alpha),
            "{} is not the file sg0-movies describes: {header:?}",
            source.display()
        );
        let (width, height) = (movie.width(), movie.height());
        let graph = if info.alpha {
            // The picture on top, its alpha as grey below (sg0_movies::FORMAT_MP4_ALPHA).
            format!(
                "[0:v]split[c][a];[c]{TO_YUV}[cy];[a]alphaextract,{TO_YUV}[ay];[cy][ay]vstack,{TAGS}[v]"
            )
        } else {
            format!("[0:v]{TO_YUV},{TAGS}[v]")
        };
        let mut command = Command::new(&options.ffmpeg);
        command
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(["-f", "rawvideo", "-pix_fmt", "bgra"])
            .arg("-video_size")
            .arg(format!("{width}x{height}"))
            .arg("-framerate")
            .arg(format!("{}/{}", info.rate, info.rate_div))
            .args(["-i", "pipe:0"]);
        if info.audio {
            command.arg("-i").arg(source);
        }
        command
            .arg("-filter_complex")
            .arg(graph)
            .args(["-map", "[v]"]);
        if info.audio {
            command.args(["-map", "1:a:0", "-c:a", "aac", "-b:a", "192k"]);
        }
        command
            .args(["-c:v", "libx264", "-preset", "fast", "-crf", "18"])
            // A ceiling that the movies at CRF 18 (13 to 15 Mbit/s) barely reach, for the
            // TV static of imv006: 112 Mbit/s uncapped, more than phones and the H.264
            // levels of 1080p decoders take, for noise that looks the same at 25.
            .args(["-maxrate", "25M", "-bufsize", "50M", "-threads"])
            .arg(options.threads.to_string())
            .args(["-movflags", "+faststart", "-f", "mp4"])
            .arg(out)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .creation_flags(BELOW_NORMAL_PRIORITY_CLASS);
        let mut ffmpeg = command
            .spawn()
            .with_context(|| format!("cannot start {}", options.ffmpeg.display()))?;
        let mut pipe = ffmpeg.stdin.take().context("no pipe to FFmpeg")?;
        // One frame, reused for the whole movie: memory stays flat whatever its length.
        let mut frame = vec![0u8; width as usize * height as usize * 4];
        let mut sent = Ok(());
        for _ in 0..info.frames {
            sent = movie.decode_next(&mut frame).and_then(|()| {
                pipe.write_all(&frame)
                    .context("FFmpeg stopped reading frames")
            });
            if sent.is_err() {
                break;
            }
        }
        // FFmpeg ends on the closed pipe; waiting for it frees the output file, which the
        // caller deletes on failure.
        drop(pipe);
        let status = ffmpeg.wait()?;
        ensure!(status.success(), "FFmpeg failed ({status})");
        // A decoding error or a closed pipe with a successful FFmpeg: a truncated movie.
        sent
    }
}
