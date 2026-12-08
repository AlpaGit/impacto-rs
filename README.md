# impacto-rs

A Rust port of [impacto](https://github.com/CommitteeOfZero/impacto) (Committee of Zero), the
open-source reimplementation of the MAGES. engine, built with a concrete goal: playing
**STEINS;GATE 0** (Steam) natively on PC, on Android, and in a web browser (WebAssembly + wgpu),
using your own legally owned game files.

No game files, scripts, translations, audio, video, or proprietary DLLs are included or
distributed. The engine reads the `.mpk` archives and videos directly from your local `USRDIR/`
folder (unmodified Steam English/Japanese installs work out of the box, as do compatible fan
patches).

## Core Principle: Match the Original Game, Not impacto

The ground truth is **the original game's behaviour** (`Game.exe` and its data), not impacto.
impacto is used as a map to understand the engine; wherever impacto is wrong, approximate,
incomplete, or slow, we verify directly against `Game.exe`, implement the exact behaviour, and
measure performance. Every deliberate deviation is documented in the source code with the
corresponding `Game.exe` address.

Verified improvements and deviations:

- **MPK archives (`impacto-io`)**: on an unknown compression type, impacto seeks to an invalid
  absolute offset and corrupts subsequent reads. Here, the entry stays listed and opening it fails
  cleanly; inconsistent archives (duplicate IDs, out-of-bounds slices, mismatched sizes) are
  rejected instead of read blindly.
- **Sprites (`impacto-assets`)**: the trailing byte of `.lay` tiles, ignored by impacto, flags
  opaque tiles. Opaque tiles are batched onto an unblended pipeline to cut GPU bandwidth on mobile
  and WebGL.
- **DDS textures (`impacto-assets`)**: impacto always decompresses DDS on the CPU. Here, BC1/BC3
  blocks upload directly to GPUs that support them (4x less VRAM for BC3, 8x less for BC1, zero
  load-time decode), falling back to RGBA decode on GPUs without BC support (such as mobile Mali).
- **2D renderer (`sg0-app`)**: each quad is a single 44-byte affine instance (impacto writes four
  40-byte vertices); textures use premultiplied alpha to avoid filtering fringes; opaque
  backgrounds and upright, unscaled, opaque character tiles skip blending; glyph outlines match
  `Game.exe`'s `sh004tlv` shader. Effect shaders are ported from `shader.mpk` (mask fade,
  monochrome, monochrome overlay, inversion). Characters follow `Game.exe` (8 slots, layers 0 to
  100, `.lay` state order, rotations and scaling from `0x43D920`), masks from `mask.mpk` load on
  first use, frames follow the thread draw-list order (`0x48BE50`), and menu render targets (8 MB
  each) are allocated lazily on first use. The message layout, ported from `Game.exe`, keeps
  accented letters inside their words, where `Game.exe` (with the French patch) ends lines at
  them ("théâ / tre").
- **Web pack (`sg0-app pack`)**: compressible entries (scripts, DDS) get static `.gz` sidecar
  copies served directly with `Content-Encoding: gzip`, shrinking cold web startup from 29.4 MB to
  6.3 MB (from 6.5 s to 3.3 s on a 40 ms / 50 Mbit/s link).
- **SC3 virtual machine (`impacto-vm`)**: verified against `Game.exe` (with addresses in comments),
  including 525 conditional calls (`FlagOnCall`) that impacto ignored, signed descending thread
  priority order, thread record layout, assignment return values, sine table, `rand()`, script
  loading, exact `BGload`/`CHAload`/`LoadPic` thread-blocking semantics, `BGswap`/`CHAswap`,
  `MSinit`, key wait, auto/skip modes, save system, and phone data model. Where the original game
  would hang or read garbage, the VM returns a structured error with script ID and address.
- **Audio (`sg0-audio`)**: ported from `Game.exe`'s per-frame mixer (`0x487A50`), with its exact
  10 channels (3 effects, 3 voices, 1 backlog voice, 3 music channels). Unlike impacto, it does not
  invent 4 "system SE" channels that do not exist on PC (`SSEplay` is a stub). Uses integer
  volumes (settings 0 to 128, scripts 0 to 100, linear gain `volume / 128`, music half-weighted and
  ducked to 85% under voices), frame-counted fades (16 frames default, or `$W[2190]`/`$W[2191]`),
  dual-channel music crossfades, and instant voice cuts on new lines. `wavtable.dat` is parsed as
  the 14,847-voice lip-sync table (4 mouth levels, 6 times per second), with bounds checks where
  the original game over-reads into the next voice. Decoding streams on a background thread so the
  audio callback never allocates, locks, or decodes.
- **Menus and phone (`sg0-menus`)**: impacto does not implement STEINS;GATE 0's menus. Every screen
  is ported function by function from `Game.exe` (title screen, in-game system menu, message boxes,
  save/load/quick load, options, backlog, TIPS, clear list, help, CG album, sound and movie
  libraries, and phone screens), using the game's exact rectangles, frame counters, blend modes,
  and glyph width table. Where the original game loops forever (shuffle playback with a single
  unlocked track), the track simply replays; on touch screens, tapping a system menu entry opens it
  directly. Addition: when the app offers two languages or more (text or voice), the options'
  base page gains a `LANGUE / LANGUAGE` and/or `VOIX / VOICE` row at its bottom, drawn like the
  other rows (its rows 120 pixels apart for 6 rows or 104 pixels apart for 7 rows to clear the
  footer); with a single track the screen is the game's to the pixel, and the choices live in the
  app's settings (`language.txt` / `voice_language.txt`, or `localStorage` on the web), not in
  the game's system data.
  For touch screens, which have no keys: a tap on a footer's "back" hint (and on the options'
  "defaults" hint) does what its key does, and on the phone the handset's own button and the
  bar's home icon go back one screen.
- **Movies (`sg0-movies`, `sg0-movie-convert`)**: verified against `Game.exe` (`0x47DB70`,
  `0x4B23F0`). Movie IDs index the game's 38-slot table at `0xDCF998` (33 occupied), not
  alphabetical directory order. Frame positions exposed to scripts match `Game.exe`'s integer-fps
  millisecond conversion scaled to 30 fps (never reporting the last frame), and the 3 alpha overlay
  movies preserve their alpha channel stacked below the picture in the converted MP4.

## Workspace Crates

| Crate | Purpose |
|---|---|
| `impacto-io` | MPK archive reader and integrity verifier |
| `impacto-assets` | PNG, `.lay` sprite layouts, DDS (raw BC + CPU fallback), streaming Ogg Vorbis (`LOOPSTART`) |
| `impacto-vm` | SC3 bytecode decoder, expression evaluator, thread scheduler, save system, phone data model |
| `sg0-assets` | CLI/library helpers for inspecting and decoding SG0 assets |
| `sg0-audio` | Real-time lock-free 10-channel mixer, `wavtable.dat` lip-sync, `cpal` (WASAPI/AAudio) and Web `AudioWorklet` |
| `sg0-menus` | Complete SG0 menu system and phone UI screens ported from `Game.exe` |
| `sg0-movies` | Pure no-dep `Game.exe` movie table, playback modes, frame math, and volume rules |
| `sg0-movie-convert` | 32-bit Windows converter using your local `bink2w32.dll` + FFmpeg to produce H.264/AAC MP4s |
| `sg0-app` | Cross-platform game app (`wgpu` + `winit`) for PC, Android, and WebAssembly, plus web pack builder |
| `sg0-cli` | `sg0` command-line utility (`list`, `extract`, `verify` MPK archives) |
| `sg0-script` | Headless VM runner and automated route verification tool |

## Building

On Windows (Git Bash), use `./x.sh`, which configures the MSVC linker for Cargo:

```sh
./x.sh test --workspace
./x.sh build --release
```

On Linux or macOS, standard `cargo test --workspace` and `cargo build --release` work directly.

### Running on PC

```sh
./x.sh run --release -p sg0-app -- "<path-to-STEINS;GATE 0>/USRDIR"
# Or stream from your own web pack (with persistent offline disk cache):
./x.sh run --release -p sg0-app -- "https://<your-host>/pack/"
```

Headless offline capture (for testing without opening a window):

```sh
./x.sh run --release -p sg0-app -- "<USRDIR>" --capture out.png --next 13 --wav out.wav
```

### Building and Serving the Web Version (WebAssembly)

1. Prepare a static web pack from your local `USRDIR/` (incremental, content-addressed, never
   committed):

   ```sh
   ./x.sh run --release -p sg0-app -- pack "<USRDIR>" ./sg0-webpack
   # Optional: add multi-language overlays (only script/system/manual differ, sharing 99.5% of files)
   ./x.sh run --release -p sg0-app -- pack --lang fr "<USRDIR>" ./sg0-webpack
   ./x.sh run --release -p sg0-app -- pack --lang en "<EN-USRDIR>" ./sg0-webpack
   # Optional: add multi-language voice tracks (accepts a USRDIR folder or a standalone .mpk file)
   ./x.sh run --release -p sg0-app -- pack --voice-lang jp --label JAPONAIS "<JP-VOICE.mpk>" ./sg0-webpack
   ./x.sh run --release -p sg0-app -- pack --voice-lang fr --label FRANCAIS "<FR-VOICE.mpk>" ./sg0-webpack
   # Optional: merge extra voices for originally unvoiced dialogues and narration (_extra_voices.tsv + <id>.ogg)
   ./x.sh run --release -p sg0-app -- pack --voice-lang fr_all --label "FR TOUT" --extra-voices "<EXTRA-DIR>" "<FR-VOICE.mpk>" ./sg0-webpack
   ```

   For local PC/Android installs without a web pack, place additional language `.mpk` archives
   under `USRDIR/lang/<code>/` (e.g. `USRDIR/lang/en/script.mpk` and `system.mpk`) and optional
   voice tracks under `USRDIR/voice_lang/<code>/voice.mpk` to enable in-game switching in Options
   (CLI flags `--lang <code>` and `--voice-lang <code>` override saved choices on PC).

   See [crates/sg0-app/WEBPACK.md](crates/sg0-app/WEBPACK.md) for the pack format and static server
   headers (`COOP`/`COEP`, `gzip_static`, `Range`).

2. Build the WebAssembly bundle and serve it locally:

   ```sh
   bash web/build.sh
   python web/serve.py --pack ./sg0-webpack
   ```

   For live development tracking a git branch with automatic rebuilds and browser reload:

   ```sh
   python tools/live-server.py --pack ./sg0-webpack
   ```

### Converting Bink 2 Movies (`.bk2` to `.mp4`)

FFmpeg decodes Bink audio natively, but does not implement Bink 2 video (`KB2j`).
`sg0-movie-convert` loads the 32-bit Bink 2 decoder already present in your local Steam game folder
(`bink2w32.dll`, or `bink2w32_sg0fr.dll` if a proxy DLL is installed; never copied or distributed),
decodes frames into a single reused buffer, and pipes them directly to FFmpeg (CPU `libx264` + AAC
with `-movflags +faststart`):

```sh
./x.sh build --release --target i686-pc-windows-msvc -p sg0-movie-convert
target/i686-pc-windows-msvc/release/sg0-movie-convert "<game-folder>" ./sg0-webpack [intro op...]
```

Converted movies are added to the web pack as the `movie` archive (existing entries are skipped
unless `--force` is passed). Measured on all 33 movies at 1080p: 10 min 38 s on 8 CPU threads,
1.28 GB total in the pack, ~24 MB converter RAM, bitrate capped at 25 Mbit/s.

### Building for Android

Requires the Android NDK and `cargo-ndk` (arm64 / `aarch64-linux-android`):

```sh
bash android/build.sh
```

The APK outputs to `target/android/sg0.apk`.

### `sg0` Archive Utility

```sh
sg0 list    <archive.mpk>                      # list entries in an MPK archive
sg0 extract <archive.mpk> <out-dir> [names...] # extract all or named entries
sg0 verify  <USRDIR>                           # decompress every archive and verify sizes
```

## STEINS;GATE 0 (Steam) Asset Overview

| Archive | Files | Contents |
|---|---|---|
| `script.mpk` | 178 | SC3 bytecode scripts (`.scx`) |
| `bg.mpk`, `mask.mpk` | 709, 20 | PNG backgrounds and transition masks |
| `chara.mpk` | 769 + 769 | Character sprite sheets (PNG) and `.lay` tile layouts |
| `system.mpk` | 30 + 1 | UI sheets and bitmap fonts (DDS DXT1/DXT5), `wavtable.dat` |
| `bgm.mpk`, `se.mpk`, `voice.mpk` | 73, 299, 14,847 | Ogg Vorbis audio |
| `shader.mpk`, `mgsshader.mpk` | 119, 29 | Direct3D 9 Cg shaders (reimplemented in WGSL) |
| `movie/` | 33 | Bink 2 videos (`.bk2`), converted to MP4 via `sg0-movie-convert` |

## Current Status

1. **MPK archives (`impacto-io`)**: complete, verified across all 17,845 game files.
2. **SC3 VM (`impacto-vm`, `sg0-script`)**: complete for full route playback (40,000 lines, no
   fast-forward), save system (compact versioned binary format with CRC-32), keyboard/mouse/pad
   input, async load waits, and phone data model.
3. **Asset decoders (`impacto-assets`, `sg0-assets`)**: complete (PNG, `.lay`, raw/decoded DDS,
   streaming Ogg Vorbis).
4. **Audio (`sg0-audio`)**: complete and wired into `sg0-app` on PC (WASAPI), Android (AAudio,
   48 kHz with background pause/resume), and Web (`AudioWorklet`), including `wavtable.dat`
   lip-sync.
5. **2D renderer (`sg0-app`)**: complete core (`wgpu` + `winit`), backgrounds, characters (`.lay`,
   expressions, lip-sync, tinting, rotations, afterimages), mask fades, effect shaders, and
   `Game.exe`-matched ADV dialogue box and font rendering.
6. **Menus and phone (`sg0-menus`)**: all screens ported from `Game.exe` (title, system menu,
   message boxes, save/load/quick load, options, backlog, help, TIPS, clear list, CG/sound/movie
   extras, and phone screens). Title screen, system menu, message boxes, and save/load screens
   (with persistent PC disk, Android app storage, and Web IndexedDB storage), options, the clear
   list, help, the extras (CG album, sound library with its music player, movie library), TIPS,
   and the backlog (with voice replay), both laid out by a port of `Game.exe`'s message layout,
   are wired into `sg0-app`, along with the phone screens (`Phone(2)`, `Phone(4)`, over-scene
   widget, and 9x16 GPU-tessellated handset animation) and smartphone touch gestures (tap on
   release, vertical drag scroll, two-finger right-click tap, pinch zoom, and Android Back).
   The app reads no pad yet, so help's controller page shows an XInput pad with
   `Game.exe`'s default button mapping.
7. **Movies (`sg0-movies`, `sg0-movie-convert`, `sg0-movie-native`)**: `Game.exe` movie table,
   VM integration, 32-bit `.bk2` to `.mp4` converter, web `<video>` playback, and native
   hardware-accelerated MP4 (H.264 + AAC) playback on Windows (Media Foundation) and Android
   (`libmediandk.so`) with zero-copy NV12 / NV12-alpha WGSL shaders, progressive HTTP(S) pack
   streaming, shared `cpal` audio mixing, 30 fps position sync, `SoundCut`, and movie volume.
8. **Android**: arm64 APK builds and boots with 48 kHz audio, touch input, and either local
   `USRDIR/` archives or remote HTTP(S) web pack streaming (`pack_url.txt` or build-time
   `SG0_PACK_URL`) with a persistent offline disk cache (`pack-cache/`) and 4 parallel loader
   workers.

## License

ISC, matching impacto. See [LICENSE](LICENSE).
