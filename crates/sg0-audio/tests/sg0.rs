//! Tests on the real game: set `SG0_USRDIR` to the `USRDIR` folder of STEINS;GATE 0 (Steam).
//! Without it they print why and pass, since the game cannot ship with the sources.
//!
//! With `SG0_AUDIO_WAV_DIR` set, each test also writes what it rendered there as a WAV file,
//! to listen to.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs::File;
use std::io::{BufReader, Cursor, Write};
use std::path::PathBuf;
use std::sync::Arc;

use impacto_assets::VorbisStream;
use impacto_io::MpkArchive;
use sg0_audio::{
    Channel, ConfigVolumes, Controller, Decoders, Levels, LipSyncTable, Mixer, Sound, engine,
};

/// Counts the allocations of the threads that ask for it.
struct Counting;

// Already const: clippy's lint misfires on Android's thread-local implementation.
#[allow(clippy::missing_const_for_thread_local)]
mod counters {
    use std::cell::Cell;

    thread_local! {
        pub static COUNTING: Cell<bool> = const { Cell::new(false) };
        pub static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    }
}
use counters::{ALLOCATIONS, COUNTING};

// SAFETY: forwards every call to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const RATE: u32 = 48_000;
/// Output frames per game frame at 48 kHz.
const FRAME: usize = 800;

fn usrdir() -> Option<PathBuf> {
    let dir = std::env::var_os("SG0_USRDIR").map(PathBuf::from);
    if dir.is_none() {
        eprintln!("SG0_USRDIR is not set: skipped");
    }
    dir
}

fn read(dir: &std::path::Path, archive: &str, name: &str) -> (u32, Arc<[u8]>) {
    let file = File::open(dir.join(archive)).expect("the archive");
    let mut mpk = MpkArchive::open(BufReader::new(file)).expect("a valid archive");
    let index = mpk.find_by_name(name).expect("the file");
    let id = mpk.entries()[index].id.0;
    (id, mpk.read_entry(index).expect("readable").into())
}

/// Every channel at gain 1 (music at 0.5).
fn unity(controller: &mut Controller) {
    controller.set_levels(Levels {
        config: ConfigVolumes {
            bgm: 128,
            se: 128,
            voice: 128,
            duck_bgm: true,
        },
        ..Levels::default()
    });
}

/// Renders `frames` stereo frames in blocks of 480 (a 10 ms device period), decoding between
/// blocks, and counts the allocations made while rendering.
fn render(mixer: &mut Mixer, decoders: &mut Decoders, frames: usize) -> (Vec<f32>, usize) {
    let mut out = vec![0.0; 2 * frames];
    ALLOCATIONS.with(|n| n.set(0));
    for block in out.chunks_mut(2 * 480) {
        decoders.pump();
        COUNTING.with(|c| c.set(true));
        mixer.render_interleaved(block);
        COUNTING.with(|c| c.set(false));
    }
    (out, ALLOCATIONS.with(Cell::get))
}

/// The whole file decoded, interleaved.
fn decode(data: Arc<[u8]>) -> (Vec<f32>, u8, Option<u64>) {
    let mut stream = VorbisStream::new(Cursor::new(data)).expect("Ogg Vorbis");
    let info = *stream.info();
    let mut pcm = Vec::new();
    while let Some(chunk) = stream.next_chunk().expect("decodes") {
        pcm.extend_from_slice(chunk);
    }
    (pcm, info.channels, info.loop_start)
}

fn left(stereo: &[f32]) -> Vec<f32> {
    stereo.iter().step_by(2).copied().collect()
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

/// Writes `stereo` to `$SG0_AUDIO_WAV_DIR/name.wav` when that variable is set.
fn wav(name: &str, stereo: &[f32]) {
    let Some(dir) = std::env::var_os("SG0_AUDIO_WAV_DIR").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).expect("the WAV folder");
    let data_len = u32::try_from(stereo.len() * 2).expect("under 4 GB");
    let mut bytes = Vec::with_capacity(44 + stereo.len() * 2);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    for v in [16u32, 0x0002_0001, RATE, RATE * 4, 0x0010_0004] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for s in stereo {
        // Lossless: clamped to the i16 range.
        bytes.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    File::create(dir.join(format!("{name}.wav")))
        .and_then(|mut f| f.write_all(&bytes))
        .expect("the WAV file");
}

#[test]
fn a_looping_effect_wraps_at_loopstart_sample_exactly_without_allocating() {
    let Some(dir) = usrdir() else { return };
    // 5.4 s at 48 kHz, LOOPSTART=25220.
    let (id, data) = read(&dir, "se.mpk", "SE01_00L.ogg");
    let (pcm, channels, loop_start) = decode(Arc::clone(&data));
    let channels = usize::from(channels);
    let loop_start = usize::try_from(loop_start.expect("a loop")).expect("small");
    let len = pcm.len() / channels;

    let (mut controller, mut mixer, mut decoders) = engine(RATE);
    unity(&mut controller);
    controller.play_se(0, id, true, false, 0, || Sound::vorbis(id, data).ok());
    let frames = len + 2 * RATE as usize;
    let (out, allocations) = render(&mut mixer, &mut decoders, frames);
    wav("se01_00l_loop", &out);

    assert_eq!(allocations, 0, "allocations while rendering, loop included");
    // Gain 1 at equal rates: the output is the file, then the file from LOOPSTART.
    for (k, frame) in out.chunks_exact(2).enumerate() {
        let source = if k < len {
            k
        } else {
            loop_start + (k - len) % (len - loop_start)
        };
        let expected = pcm[source * channels].clamp(-1.0, 1.0);
        assert_eq!(frame[0], expected, "frame {k} (file frame {source})");
    }
    assert!(controller.is_playing(Channel::Se0));
}

#[test]
fn music_at_44_1_khz_is_resampled_to_48_khz_at_the_same_level() {
    let Some(dir) = usrdir() else { return };
    let (id, data) = read(&dir, "bgm.mpk", "bgm34.ogg");
    let (pcm, channels, _) = decode(Arc::clone(&data));
    assert_eq!(channels, 2);

    let (mut controller, mut mixer, mut decoders) = engine(RATE);
    unity(&mut controller);
    controller.play_bgm(id, 1, 0, || Sound::vorbis(id, data).ok());
    let (out, allocations) = render(&mut mixer, &mut decoders, 2 * RATE as usize);
    wav("bgm34_resampled", &out);
    assert_eq!(allocations, 0);

    // Music plays at half gain. Compare each output frame with the source read at the same
    // time by linear interpolation: they agree to well under 1 % of full scale.
    let source = left(&pcm);
    let mut error = Vec::new();
    for (k, frame) in out.chunks_exact(2).enumerate().skip(4) {
        let x = k as f64 * 44_100.0 / 48_000.0;
        // Lossless: positive and small.
        let i = x as usize;
        let t = (x - i as f64) as f32;
        let expected = 0.5 * (source[i] + t * (source[i + 1] - source[i]));
        error.push(frame[0] - expected);
    }
    let level = rms(&left(&out));
    assert!(level > 0.02, "silent: {level}");
    assert!(rms(&error) < 0.002, "resampling error {}", rms(&error));
}

#[test]
fn music_fades_out_over_16_frames_and_a_voice_cuts_the_previous_line() {
    let Some(dir) = usrdir() else { return };
    let (bgm, bgm_data) = read(&dir, "bgm.mpk", "bgm228.ogg");
    let (v1, v1_data) = read(&dir, "voice.mpk", "SG0_00_01_DAR0000.ogg");
    let (v2, v2_data) = read(&dir, "voice.mpk", "SG0_00_01_DAR0001.ogg");
    let (mut controller, mut mixer, mut decoders) = engine(RATE);
    controller.set_levels(Levels::default());

    controller.play_bgm(bgm, 1, 0, || Sound::vorbis(bgm, bgm_data).ok());
    controller.play_voice(0, v1, false, || Sound::vorbis(v1, v1_data).ok());
    let (first, _) = render(&mut mixer, &mut decoders, 30 * FRAME);
    assert!(controller.is_playing(Channel::Voice0));
    assert!(controller.amplitude(Channel::Voice0) > 0.0);
    let (played, rate) = controller.position(Channel::Voice0).expect("playing");
    assert_eq!(rate, 48_000);
    assert!(played >= 29 * FRAME as u64, "{played}");

    controller.play_voice(0, v2, false, || Sound::vorbis(v2, v2_data).ok());
    controller.stop_bgm(0, false);
    let (second, allocations) = render(&mut mixer, &mut decoders, 30 * FRAME);
    assert_eq!(allocations, 0);
    let mut all = first;
    all.extend_from_slice(&second);
    wav("voice_cut_bgm_fade", &all);

    assert_eq!(controller.file(Channel::Voice0), Some(v2));
    let (played, _) = controller.position(Channel::Voice0).expect("playing");
    // The game frame that sees the request silences the old line; the next one starts the
    // new line, which then played 29 of the 30 frames.
    assert_eq!(played, 29 * FRAME as u64);
    // The music is gone after its 16-frame fade (plus the frame that starts it).
    assert_eq!(controller.file(Channel::Bgm0), None);
}

#[test]
fn wavtable_covers_every_voice_and_gives_mouth_levels_while_it_plays() {
    let Some(dir) = usrdir() else { return };
    let (_, table) = read(&dir, "system.mpk", "wavtable.dat");
    let table = LipSyncTable::new(table).expect("a valid wavtable.dat");
    let voices = MpkArchive::open(BufReader::new(
        File::open(dir.join("voice.mpk")).expect("voice.mpk"),
    ))
    .expect("a valid voice.mpk")
    .entries()
    .len();
    assert_eq!(table.len(), voices);
    assert_eq!(table.len(), 14_847);

    let name = "SG0_00_01_DAR0000.ogg";
    let (id, data) = read(&dir, "voice.mpk", name);
    let levels = table.levels(id).expect("an entry");
    let (mut controller, mut mixer, mut decoders) = engine(RATE);
    controller.play_voice(0, id, false, || Sound::vorbis(id, data).ok());
    let mut seen = [0usize; 4];
    for _ in 0..levels * 10 {
        render(&mut mixer, &mut decoders, FRAME);
        seen[usize::from(controller.lip_level(Channel::Voice0, &table))] += 1;
    }
    // The mouth opens and closes during the line.
    assert!(
        seen[0] > 0 && seen[1] + seen[2] + seen[3] > levels,
        "{seen:?}"
    );
}
