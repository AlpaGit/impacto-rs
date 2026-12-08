//! The winit event loop shared by PC and Android: one window, a wgpu surface, a 60 Hz clock
//! for the game's frames, and a loading thread whose results arrive as winit user events.
//!
//! Deviation from impacto, which redraws at every frame: the game's frames run at 60 Hz, but
//! the screen is redrawn only when a frame changed it (a fade, text appearing, a new
//! background). While a line waits to be read, the GPU does nothing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use sg0_movie_native::{
    AudioControl, DEFAULT_AUDIO_SAMPLE_RATE, MoviePlayer, MovieSource, OpenOptions, PollStatus,
};
use sg0_movies::MovieId;
use winit::application::ApplicationHandler;
use winit::event::{
    ElementState, MouseButton, MouseScrollDelta, StartCause, TouchPhase as WinitTouchPhase,
    WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

use crate::app::App;
use crate::assets::Loaded;
use crate::assets::file::FileSource;
use crate::assets::pack_http::PackSource;
use crate::assets::thread::ThreadLoader;
use crate::controls::{Button, TouchPhase};
use crate::movie::MovieCommand;
use crate::render;
use crate::scene::{Display, HostRequest};

use super::dir_store::DirStore;

/// One frame of the game.
const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);
/// Concurrent HTTP workers when streaming a remote web pack: hides network latency across the
/// 178 startup scripts while keeping memory flat (4 reusable download buffers).
const PACK_WORKERS: usize = 4;

/// Where native builds (PC and Android) read the game's files from.
pub enum DataSource {
    /// Local `USRDIR/` folder containing `.mpk` archives.
    Local(PathBuf),
    /// Remote web pack over HTTP(S), with an optional persistent write-through disk cache.
    Pack { url: String, cache: Option<PathBuf> },
}

/// Resolves a game movie id (`sg0_movies::MovieId`) to a local MP4 file or progressive HTTP(S)
/// URL from a web pack.
enum MovieCatalog {
    Pack {
        source: Arc<PackSource>,
        entries: HashMap<u8, (String, u64)>,
    },
    Local(HashMap<u8, PathBuf>),
}

impl MovieCatalog {
    fn resolve(&self, id: u8) -> Option<MovieSource> {
        match self {
            Self::Pack { source, entries } => {
                let (file, size) = entries.get(&id)?;
                Some(source.movie_source(file, *size))
            }
            Self::Local(files) => files.get(&id).cloned().map(MovieSource::File),
        }
    }
}

/// Scans `<usrdir>/movie/` and `<usrdir>/../movie/` for converted `.mp4` files matching the
/// names in `sg0_movies`'s table (e.g. `intro.mp4`, `op.mp4`, `imv005.mp4`).
fn scan_local_movies(usrdir: &Path) -> Option<MovieCatalog> {
    let mut dirs = vec![usrdir.join("movie")];
    if let Some(parent) = usrdir.parent() {
        dirs.push(parent.join("movie"));
    }
    let mut files = HashMap::new();
    for id in 0..=37i32 {
        let Some(movie) = MovieId::new(id) else {
            continue;
        };
        let filename = format!("{}.mp4", movie.name());
        if let Some(found) = dirs.iter().map(|d| d.join(&filename)).find(|p| p.is_file()) {
            files.insert(movie.get(), found);
        }
    }
    if files.is_empty() {
        None
    } else {
        tracing::info!(count = files.len(), "local MP4 movies found");
        Some(MovieCatalog::Local(files))
    }
}

/// Currently decoding native movie on PC or Android.
struct ActiveMovie {
    serial: u32,
    player: MoviePlayer,
    gain: f32,
}

struct SpawnedSource {
    loader: ThreadLoader,
    movie_catalog: Option<MovieCatalog>,
    movie_catalog_rx: Option<mpsc::Receiver<Option<MovieCatalog>>>,
}

impl DataSource {
    /// Starts background loading thread(s) for this source (used by desktop offline capture).
    ///
    /// # Errors
    /// Invalid pack URL, or a worker thread cannot be started.
    #[cfg(not(target_os = "android"))]
    pub fn spawn(self, deliver: impl Fn(Loaded) + Send + Sync + 'static) -> Result<ThreadLoader> {
        match self {
            Self::Local(usrdir) => ThreadLoader::spawn(FileSource::new(usrdir), deliver),
            Self::Pack { url, cache } => {
                ThreadLoader::spawn_pool(PackSource::new(url, cache)?, PACK_WORKERS, deliver)
            }
        }
    }

    /// Starts background loading thread(s) and resolves the optional converted MP4 movie catalog
    /// without blocking startup.
    fn spawn_with_movies(
        self,
        deliver: impl Fn(Loaded) + Send + Sync + 'static,
    ) -> Result<SpawnedSource> {
        match self {
            Self::Local(usrdir) => {
                let movie_catalog = scan_local_movies(&usrdir);
                let loader = ThreadLoader::spawn(FileSource::new(usrdir), deliver)?;
                Ok(SpawnedSource {
                    loader,
                    movie_catalog,
                    movie_catalog_rx: None,
                })
            }
            Self::Pack { url, cache } => {
                // Arc: shared by the worker pool and the one-shot movie catalog lookup so
                // `manifest.txt` and the TLS pool are reused.
                let pack = Arc::new(PackSource::new(url, cache)?);
                let loader = ThreadLoader::spawn_pool(Arc::clone(&pack), PACK_WORKERS, deliver)?;
                let (tx, rx) = mpsc::channel();
                let pack_bg = Arc::clone(&pack);
                let _ = std::thread::Builder::new()
                    .name("movie-index".into())
                    .spawn(move || {
                        let catalog = match pack_bg.movie_entries() {
                            Ok(Some(entries)) if !entries.is_empty() => {
                                tracing::info!(count = entries.len(), "pack MP4 movies available");
                                Some(MovieCatalog::Pack {
                                    source: pack_bg,
                                    entries,
                                })
                            }
                            Ok(_) => None,
                            Err(error) => {
                                tracing::warn!(%error, "cannot read pack movie index");
                                None
                            }
                        };
                        let _ = tx.send(catalog);
                    });
                Ok(SpawnedSource {
                    loader,
                    movie_catalog: None,
                    movie_catalog_rx: Some(rx),
                })
            }
        }
    }
}

/// Files inside the saves folder storing the player's chosen language and voice overlay codes.
const LANGUAGE_FILE: &str = "language.txt";
const VOICE_LANGUAGE_FILE: &str = "voice_language.txt";

/// Runs the app on `source` until its window closes, keeping the save data in `saves`. `hint`
/// is shown if the game files are missing; `seed` drives the scripts' random numbers;
/// `language` and `voice_language` override the saved preferences when given.
///
/// # Errors
/// The event loop fails, the source cannot be set up, or the GPU cannot be set up.
#[allow(clippy::too_many_arguments)]
pub fn run(
    event_loop: EventLoop<Loaded>,
    source: DataSource,
    saves: PathBuf,
    hint: String,
    seed: u32,
    language: Option<String>,
    voice_language: Option<String>,
) -> Result<()> {
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let SpawnedSource {
        loader,
        movie_catalog,
        movie_catalog_rx,
    } = source.spawn_with_movies(move |loaded| {
        // Fails only once the event loop is gone, when results no longer matter.
        let _ = proxy.send_event(loaded);
    })?;
    // The game plays silent rather than not at all without a sound device. Movie audio mixes
    // into the same cpal stream via `Output::start_with` (zero locks on the audio thread).
    let (output, sound, movie_audio, movie_sample_rate) =
        match sg0_audio::Output::start_with(|rate| {
            let (ctrl, mut tap) = sg0_movie_native::audio_channel();
            ((ctrl, rate), move |stereo: &mut [f32]| {
                tap.mix_interleaved(stereo);
            })
        }) {
            Ok((output, controller, (movie_audio, rate))) => {
                (Some(output), Some(controller), Some(movie_audio), rate)
            }
            Err(error) => {
                tracing::warn!(%error, "no sound");
                (None, None, None, DEFAULT_AUDIO_SAMPLE_RATE)
            }
        };
    let mut shell = Shell {
        instance: wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
        ),
        // Drop order: stop movie decoder thread before clearing its audio tap and closing cpal.
        movie_player: None,
        movie_audio,
        movie_sample_rate,
        movie_catalog,
        movie_catalog_rx,
        pending_movie: None,
        output,
        sound_paused: false,
        saves: saves.clone(),
        pending: Some(Pending {
            loader,
            hint,
            seed,
            sound,
            saves,
            language,
            voice_language,
        }),
        window: None,
        clock: None,
        format: None,
        surface: None,
        app: None,
        error: None,
    };
    event_loop.run_app(&mut shell)?;
    shell.error.map_or(Ok(()), Err)
}

/// What the app is made of once a window gives a GPU.
struct Pending {
    loader: ThreadLoader,
    hint: String,
    seed: u32,
    sound: Option<sg0_audio::Controller>,
    saves: PathBuf,
    language: Option<String>,
    voice_language: Option<String>,
}

struct Shell {
    instance: wgpu::Instance,
    /// Active native MP4 decoder; declared before `movie_audio` and `output` for clean teardown.
    movie_player: Option<ActiveMovie>,
    /// Sends movie PCM streams into the shared cpal output stream.
    movie_audio: Option<AudioControl>,
    movie_sample_rate: u32,
    movie_catalog: Option<MovieCatalog>,
    movie_catalog_rx: Option<mpsc::Receiver<Option<MovieCatalog>>>,
    /// Movie requested by the VM before `movie_catalog_rx` finished resolving `movie/index-*.txt`.
    pending_movie: Option<MovieCommand>,
    /// Plays while it lives; kept on the event loop's thread, which created it.
    output: Option<sg0_audio::Output>,
    /// The output was paused in the background; it plays from the start, so only a resume
    /// after a suspend restarts it.
    sound_paused: bool,
    /// Directory storing save files and host preferences (`language.txt`).
    saves: PathBuf,
    /// Handed to the app when the first window gives us a GPU.
    pending: Option<Pending>,
    /// When the game's frame 0 was, and how many frames ran since; `None` while in the
    /// background, so that coming back does not try to catch up.
    clock: Option<(Instant, u64)>,
    /// Shared with the surface, which must keep the window alive as long as it exists.
    window: Option<Arc<Window>>,
    /// The format the app's pipeline renders to, chosen with the first surface.
    format: Option<wgpu::TextureFormat>,
    /// Gone while the app is in the background on Android.
    surface: Option<(wgpu::Surface<'static>, wgpu::SurfaceConfiguration)>,
    app: Option<App<ThreadLoader>>,
    error: Option<anyhow::Error>,
}

impl Shell {
    /// Creates the window, the GPU device and the app the first time; a new surface each
    /// time (Android destroys it when the app goes to the background).
    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let window = match &self.window {
            Some(window) => Arc::clone(window),
            None => {
                let attributes = Window::default_attributes()
                    .with_title("STEINS;GATE 0")
                    .with_inner_size(winit::dpi::LogicalSize::new(1280, 720));
                let window = Arc::new(event_loop.create_window(attributes)?);
                self.window = Some(Arc::clone(&window));
                window
            }
        };
        let surface = self.instance.create_surface(Arc::clone(&window))?;
        let (app, format) = match (&self.app, self.format) {
            (Some(app), Some(format)) => (app, format),
            _ => {
                let (adapter, device, queue) =
                    pollster::block_on(render::request_device(&self.instance, Some(&surface)))?;
                let format =
                    render::pick_surface_format(&surface.get_capabilities(&adapter).formats)
                        .context("the GPU cannot draw to this window")?;
                let p = self.pending.take().context("the app was started twice")?;
                let language = p
                    .language
                    .or_else(|| read_preference(&p.saves, LANGUAGE_FILE));
                let voice_language = p
                    .voice_language
                    .or_else(|| read_preference(&p.saves, VOICE_LANGUAGE_FILE));
                let store = Box::new(DirStore::new(p.saves));
                let mut app = App::new(
                    device,
                    queue,
                    format,
                    p.loader,
                    p.hint,
                    p.seed,
                    p.sound,
                    Some(store),
                    language,
                    voice_language,
                );
                if self.movie_catalog.is_some() || self.movie_catalog_rx.is_some() {
                    app.set_movie_player(true);
                }
                (&*self.app.insert(app), *self.format.insert(format))
            }
        };
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width,
            height: size.height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        if size.width != 0 && size.height != 0 {
            surface.configure(app.device(), &config);
        }
        self.surface = Some((surface, config));
        self.clock = Some((Instant::now(), 0));
        window.request_redraw();
        Ok(())
    }

    fn resize(&mut self, width: u32, height: u32) {
        let (Some(app), Some((surface, config))) = (&self.app, &mut self.surface) else {
            return;
        };
        config.width = width;
        config.height = height;
        if width != 0 && height != 0 {
            surface.configure(app.device(), config);
        }
    }

    fn redraw(&mut self) {
        let (Some(app), Some((surface, config)), Some(window)) =
            (&mut self.app, &self.surface, &self.window)
        else {
            return;
        };
        if config.width == 0 || config.height == 0 {
            return;
        }
        let (frame, reconfigure) = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            // Shown again later with a redraw of its own.
            wgpu::CurrentSurfaceTexture::Occluded => return,
            // Redraws only happen on demand, so nothing else would try again and the frame
            // would be lost.
            wgpu::CurrentSurfaceTexture::Timeout => {
                tracing::warn!("timed out waiting for a frame; trying again");
                window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                surface.configure(app.device(), config);
                window.request_redraw();
                return;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                tracing::error!("the surface texture could not be acquired");
                return;
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        app.render(&view, config.width, config.height);
        window.pre_present_notify();
        app.queue().present(frame);
        if reconfigure {
            surface.configure(app.device(), config);
        }
    }

    /// Runs the frames due, and plans the next wake-up.
    fn tick(&mut self, event_loop: &ActiveEventLoop) {
        let (Some(app), Some((start, done)), Some(window)) =
            (&mut self.app, &mut self.clock, &self.window)
        else {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        };
        let due = (start.elapsed().as_nanos() / FRAME.as_nanos()) as u64;
        if due > *done {
            // Check whether the background pack movie catalog resolved.
            if let Some(rx) = &self.movie_catalog_rx {
                match rx.try_recv() {
                    Ok(Some(catalog)) => {
                        self.movie_catalog_rx = None;
                        self.movie_catalog = Some(catalog);
                        if let Some(cmd) = self.pending_movie.take()
                            && !start_native_movie(
                                cmd,
                                self.movie_catalog.as_ref(),
                                self.movie_sample_rate,
                                &mut self.movie_audio,
                                &mut self.movie_player,
                            )
                        {
                            app.movie_ended(true);
                        }
                    }
                    Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                        self.movie_catalog_rx = None;
                        app.set_movie_player(false);
                        if self.pending_movie.take().is_some() {
                            app.movie_ended(true);
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            // Poll the active native movie decoder before stepping the VM so its current
            // presentation timestamp and NV12 frame are ready for this tick.
            if let Some(active) = &mut self.movie_player {
                let gain = app.movie_gain();
                if (gain - active.gain).abs() > 1e-4 {
                    active.gain = gain;
                    active.player.set_gain(gain);
                    if let Some(ctrl) = &mut self.movie_audio {
                        ctrl.set_gain(gain);
                    }
                }
                match active.player.poll_frame() {
                    PollStatus::Loading | PollStatus::KeepFrame => {}
                    PollStatus::NewFrame => {
                        if let Some(frame) = active.player.current_frame() {
                            app.movie_frame_nv12(
                                active.serial,
                                frame.width,
                                frame.height,
                                &frame.y,
                                &frame.uv,
                                frame.pts_seconds(),
                            );
                        }
                    }
                    PollStatus::Ended => {
                        app.movie_ended(false);
                        if let Some(ctrl) = &mut self.movie_audio {
                            ctrl.clear();
                        }
                        self.movie_player = None;
                    }
                    PollStatus::Failed => {
                        tracing::warn!(
                            error = active.player.error().unwrap_or("unknown"),
                            "native movie playback failed"
                        );
                        app.movie_ended(true);
                        if let Some(ctrl) = &mut self.movie_audio {
                            ctrl.clear();
                        }
                        self.movie_player = None;
                    }
                }
            }
            // The app caps the catch-up after a stall; the clock forgets what it skipped.
            let frames = u32::try_from(due - *done).unwrap_or(u32::MAX);
            *done = due;
            if app.tick(frames) {
                window.request_redraw();
            }
            if let Some(cmd) = app.take_movie() {
                match cmd {
                    MovieCommand::Stop => {
                        self.pending_movie = None;
                        if let Some(ctrl) = &mut self.movie_audio {
                            ctrl.clear();
                        }
                        self.movie_player = None;
                    }
                    play @ MovieCommand::Play { .. } => {
                        self.pending_movie = None;
                        if let Some(ctrl) = &mut self.movie_audio {
                            ctrl.clear();
                        }
                        self.movie_player = None;
                        if self.movie_catalog_rx.is_some() {
                            // Still fetching the pack's movie index: hold the command until
                            // the background thread delivers the catalog (VM waits cleanly).
                            self.pending_movie = Some(play);
                        } else if !start_native_movie(
                            play,
                            self.movie_catalog.as_ref(),
                            self.movie_sample_rate,
                            &mut self.movie_audio,
                            &mut self.movie_player,
                        ) {
                            app.movie_ended(true);
                        }
                    }
                }
            }
            // Android is always full screen, in the device's size.
            let windowed = !cfg!(target_os = "android");
            while let Some(request) = app.take_request() {
                match request {
                    HostRequest::Exit => event_loop.exit(),
                    HostRequest::ToggleFullScreen if windowed => {
                        let full = window
                            .fullscreen()
                            .is_none()
                            .then_some(Fullscreen::Borderless(None));
                        window.set_fullscreen(full);
                    }
                    HostRequest::Display(display) if windowed => {
                        let full = display.full_screen.then_some(Fullscreen::Borderless(None));
                        window.set_fullscreen(full);
                        if !display.full_screen {
                            let (width, height) = window_size(display.resolution);
                            let _ = window
                                .request_inner_size(winit::dpi::LogicalSize::new(width, height));
                        }
                    }
                    HostRequest::Language(code) => {
                        write_preference(&self.saves, LANGUAGE_FILE, &code);
                    }
                    HostRequest::VoiceLanguage(code) => {
                        write_preference(&self.saves, VOICE_LANGUAGE_FILE, &code);
                    }
                    _ => {}
                }
            }
            app.set_display(Display {
                full_screen: !windowed || window.fullscreen().is_some(),
                resolution: resolution_of(window.inner_size().width),
            });
        }
        // FRAME is 16.7 ms: the product stays far below u32::MAX frames.
        let next = *start + FRAME * (*done + 1) as u32;
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }

    /// Hands an input result to the window: a redraw if the screen changed.
    fn changed(&self, changed: bool) {
        if let (true, Some(window)) = (changed, &self.window) {
            window.request_redraw();
        }
    }

    /// The pointer moved to `at`, in window pixels, or left the window.
    fn point(&mut self, at: Option<(f64, f64)>) {
        if let (Some(app), Some((_, config))) = (&mut self.app, &self.surface) {
            let at = at.map(|(x, y)| (x as f32, y as f32));
            app.point(at, config.width, config.height);
        }
    }

    fn button(&mut self, button: Button, down: bool) {
        if let Some(app) = &mut self.app {
            let changed = app.button(button, down);
            self.changed(changed);
        }
    }
}

/// Opens `cmd` on `movie_player` using `catalog`. Returns `false` if the movie is unavailable
/// or failed to open (caller should inform `app.movie_ended(true)`).
fn start_native_movie(
    cmd: MovieCommand,
    catalog: Option<&MovieCatalog>,
    sample_rate: u32,
    movie_audio: &mut Option<AudioControl>,
    movie_player: &mut Option<ActiveMovie>,
) -> bool {
    let MovieCommand::Play {
        id,
        looping,
        gain,
        serial,
    } = cmd
    else {
        return true;
    };
    let Some(source) = catalog.and_then(|c| c.resolve(id)) else {
        return false;
    };
    let opts = OpenOptions {
        looping,
        audio_sample_rate: sample_rate,
        decode_audio: movie_audio.is_some(),
    };
    match MoviePlayer::open(source, opts) {
        Ok(mut player) => {
            player.set_gain(gain);
            if let (Some(ctrl), Some(audio)) = (movie_audio.as_mut(), player.take_audio()) {
                let _ = ctrl.attach(audio, gain);
            }
            *movie_player = Some(ActiveMovie {
                serial,
                player,
                gain,
            });
            true
        }
        Err(error) => {
            tracing::warn!(id, %error, "cannot open native movie");
            false
        }
    }
}

fn read_preference(saves: &Path, filename: &str) -> Option<String> {
    let text = std::fs::read_to_string(saves.join(filename)).ok()?;
    let code = text.lines().next()?.trim();
    if code.is_empty() {
        None
    } else {
        Some(code.to_owned())
    }
}

fn write_preference(saves: &Path, filename: &str, code: &str) {
    if let Err(error) = std::fs::create_dir_all(saves)
        .and_then(|()| std::fs::write(saves.join(filename), format!("{code}\n")))
    {
        tracing::warn!(%error, filename, "cannot save preference");
    }
}

impl ApplicationHandler<Loaded> for Shell {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } | StartCause::Poll = cause {
            self.tick(event_loop);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.tick(event_loop);
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, loaded: Loaded) {
        if let (Some(app), Some(window)) = (&mut self.app, &self.window)
            && app.on_loaded(loaded)
        {
            window.request_redraw();
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let (true, Some(output)) = (self.sound_paused, &self.output) {
            match output.resume() {
                Ok(()) => self.sound_paused = false,
                Err(error) => tracing::warn!(%error, "the sound could not play again"),
            }
        }
        if let Some(active) = &mut self.movie_player {
            active.player.set_paused(false);
        }
        if let Err(error) = self.start(event_loop) {
            self.error = Some(error);
            event_loop.exit();
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        self.surface = None;
        // The game pauses in the background, as on the original, and so does its sound.
        self.clock = None;
        if let Some(active) = &mut self.movie_player {
            active.player.set_paused(true);
        }
        if let (false, Some(output)) = (self.sound_paused, &self.output) {
            match output.pause() {
                Ok(()) => self.sound_paused = true,
                Err(error) => tracing::warn!(%error, "the sound could not pause"),
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                self.resize(size.width, size.height);
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::CursorMoved { position, .. } => {
                self.point(Some((position.x, position.y)));
            }
            WindowEvent::CursorLeft { .. } => self.point(None),
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => Button::Primary,
                    MouseButton::Right => Button::Secondary,
                    MouseButton::Middle => Button::Middle,
                    _ => return,
                };
                self.button(button, state == ElementState::Pressed);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                // A notch is a line, or 120 pixels where the wheel reports pixels (Windows'
                // WHEEL_DELTA, which the game divides by).
                let notches = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y.round() as i32,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 120.0).round() as i32,
                };
                if let Some(app) = &mut self.app {
                    app.wheel(notches);
                }
            }
            WindowEvent::Touch(touch) => {
                let phase = match touch.phase {
                    WinitTouchPhase::Started => TouchPhase::Start,
                    WinitTouchPhase::Moved => TouchPhase::Move,
                    WinitTouchPhase::Ended => TouchPhase::End,
                    WinitTouchPhase::Cancelled => TouchPhase::Cancel,
                };
                if let (Some(app), Some((_, config))) = (&mut self.app, &self.surface) {
                    let changed = app.touch(
                        touch.id,
                        phase,
                        touch.location.x as f32,
                        touch.location.y as f32,
                        config.width,
                        config.height,
                    );
                    self.changed(changed);
                }
            }
            WindowEvent::Focused(false) => {
                if let Some(app) = &mut self.app {
                    app.release_all();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if !event.repeat => {
                let down = event.state == ElementState::Pressed;
                // Android system Back button / edge-swipe Back arrives as BrowserBack with an
                // unidentified physical key: map it to right-click / Cancel / System Menu.
                if matches!(
                    event.logical_key,
                    Key::Named(NamedKey::BrowserBack | NamedKey::GoBack)
                ) {
                    if down && let Some(app) = &mut self.app {
                        let changed = app.touch_back();
                        self.changed(changed);
                    }
                    return;
                }
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                if let (Some(app), Some(name)) = (&mut self.app, code_name(code)) {
                    let changed = app.key(name, down);
                    self.changed(changed);
                }
            }
            _ => {}
        }
    }
}

/// The W3C name of the keys the game binds (see [`crate::controls`]); others do nothing.
fn code_name(code: KeyCode) -> Option<&'static str> {
    use KeyCode::*;
    Some(match code {
        ArrowUp => "ArrowUp",
        ArrowDown => "ArrowDown",
        ArrowLeft => "ArrowLeft",
        ArrowRight => "ArrowRight",
        KeyW => "KeyW",
        KeyA => "KeyA",
        KeyS => "KeyS",
        KeyD => "KeyD",
        KeyX => "KeyX",
        KeyQ => "KeyQ",
        KeyE => "KeyE",
        KeyZ => "KeyZ",
        KeyC => "KeyC",
        KeyR => "KeyR",
        KeyF => "KeyF",
        Numpad0 => "Numpad0",
        Numpad1 => "Numpad1",
        Numpad2 => "Numpad2",
        Numpad3 => "Numpad3",
        Numpad4 => "Numpad4",
        Numpad6 => "Numpad6",
        Numpad7 => "Numpad7",
        Numpad8 => "Numpad8",
        Numpad9 => "Numpad9",
        NumpadEnter => "NumpadEnter",
        NumpadDivide => "NumpadDivide",
        NumpadSubtract => "NumpadSubtract",
        NumpadAdd => "NumpadAdd",
        Enter => "Enter",
        Space => "Space",
        Backspace => "Backspace",
        Delete => "Delete",
        Insert => "Insert",
        Home => "Home",
        End => "End",
        PageUp => "PageUp",
        PageDown => "PageDown",
        Comma => "Comma",
        Period => "Period",
        BracketLeft => "BracketLeft",
        BracketRight => "BracketRight",
        Digit1 => "Digit1",
        ControlLeft => "ControlLeft",
        ControlRight => "ControlRight",
        Escape => "Escape",
        F1 => "F1",
        F2 => "F2",
        F3 => "F3",
        F4 => "F4",
        F5 => "F5",
        F6 => "F6",
        F7 => "F7",
        F8 => "F8",
        F9 => "F9",
        F10 => "F10",
        F11 => "F11",
        _ => return None,
    })
}

/// The window's size for the options' resolution.
fn window_size(resolution: u8) -> (u32, u32) {
    match resolution {
        0 => (1024, 576),
        1 => (1280, 720),
        _ => (1920, 1080),
    }
}

/// The options' resolution nearest a window `width` pixels wide.
fn resolution_of(width: u32) -> u8 {
    match width {
        ..1152 => 0,
        1152..1600 => 1,
        _ => 2,
    }
}
