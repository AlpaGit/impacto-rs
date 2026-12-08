//! The engine core shared by every platform: loads what the game needs, runs the script VM
//! one frame (1/60 s) at a time, and draws the [`Scene`]. Platforms own the window or canvas,
//! the clock and the input; they call [`App::tick`], [`App::on_loaded`] and the input methods,
//! and redraw ([`App::render`]) when one of them says the screen changed.
//!
//! Nothing here waits for a file: requests go to a [`Loader`] and come back later.

use impacto_vm::{START_SCRIPT, ScriptId, ScriptSource, Vm, vars};

use crate::assets::{
    Archive, Asset, Chara, EntryInfo, FileId, LanguageInfo, Loaded, Loader, Request,
};
use crate::chara::Sprite;
use crate::controls::{Action, Button, Controls, TouchPhase};
use crate::extra_voices::{EXTRA_VOICES_FILE_ID, ExtraVoices};
use crate::font::{self, Font, Sheet};
use crate::layout;
use crate::menu;
use crate::render::{Filter, QuadBatch, Renderer};
use crate::scene::{Display, HostRequest, Scene};
use crate::screens::Screens;
use crate::sound::Sound;
use crate::storage::{self, Job, Key, SaveStore};
use crate::text;
use crate::thumbnails::Thumbnails;

/// Quads of a typical frame; the batch grows if a scene needs more.
const BATCH_CAPACITY: usize = 2048;
/// Frames a late tick may catch up at once; beyond, the game slows down instead of
/// freezing to run them all.
const MAX_CATCH_UP: u32 = 8;
/// The font's first sheet, whose height is where the second one starts.
const FONT_SHEETS: [&str; 2] = ["font_a.dds", "font_b.dds"];
const FONT_A_HEIGHT: u32 = 4096;
/// The lip-sync levels of every voice, in `system.mpk`.
const WAVTABLE: &str = "wavtable.dat";

/// Every script of `script.mpk`, read before the VM starts: the VM reads scripts
/// synchronously, while sources answer later. 5.6 MB for SG0.
#[derive(Default)]
struct Scripts {
    /// By id; `None` until loaded.
    files: Vec<Option<Vec<u8>>>,
    /// Entries of `script.mpk`, and how many of them have not arrived.
    listed: usize,
    missing: usize,
}

#[derive(Debug, thiserror::Error)]
#[error("script {0} is not in script.mpk")]
pub struct MissingScript(u32);

impl ScriptSource for Scripts {
    type Error = MissingScript;

    fn read(&mut self, id: ScriptId, buf: &mut Vec<u8>) -> Result<(), MissingScript> {
        let data = self
            .files
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .ok_or(MissingScript(id.0))?;
        buf.extend_from_slice(data);
        Ok(())
    }
}

/// What is still loading before the game can start.
struct Startup {
    scripts_listed: bool,
    voice_languages_listed: bool,
    /// The first font sheet to arrive, kept until the other one gives the texture's size.
    sheet: Option<Sheet>,
    /// The font once both sheets are on the GPU.
    font: Option<Font>,
    /// `wavtable.dat`, read once the game runs.
    wavtable: Option<FileId>,
}

/// Hot-reload state while switching languages in Options.
#[derive(Default)]
struct LangReload {
    scripts_listed: bool,
    /// First font sheet to arrive while reloading.
    sheet: Option<Sheet>,
    /// Ready once both font sheets are on the GPU.
    font: Option<Font>,
}

struct Running<L> {
    scene: Scene<L>,
    vm: Vm,
    screens: Screens,
}

enum State<L> {
    Loading(L, Startup),
    /// Boxed: built once at startup, then never moved with the state.
    Running(Box<Running<L>>),
    Message(String),
}

pub struct App<L> {
    renderer: Renderer,
    debug: text::Font,
    batch: QuadBatch,
    /// `None` only while moving between states.
    state: Option<State<L>>,
    scripts: Scripts,
    /// Shown under errors about missing data: where this platform expects it.
    hint: String,
    seed: u32,
    /// The sound output's controls, handed to the scene when the game starts.
    sound: Option<sg0_audio::Controller>,
    controls: Controls,
    /// Where the save data is kept; `None` keeps it in memory (offline capture).
    store: Option<Box<dyn SaveStore>>,
    thumbnails: Thumbnails,
    /// Preferred language code from host settings (or CLI `--lang`), applied once the source
    /// reports its available languages.
    preferred_language: Option<String>,
    /// Languages offered by the active source.
    languages: Vec<LanguageInfo>,
    /// Index of the active language in `languages`.
    language_index: usize,
    /// Pending `HostRequest::Language` to persist on the host.
    language_request: Option<String>,
    /// Preferred voice language code from host settings (or CLI `--voice-lang`), applied once
    /// the source reports its available voice tracks.
    preferred_voice_language: Option<String>,
    /// Voice languages offered by the active source.
    voice_languages: Vec<LanguageInfo>,
    /// Index of the active voice language in `voice_languages`.
    voice_language_index: usize,
    /// Pending `HostRequest::VoiceLanguage` to persist on the host.
    voice_language_request: Option<String>,
    /// In-flight `Request::Index(Archive::VOICE)` requests (guards against rapid switches).
    voice_index_pending: u32,
    /// In-flight `Request::Bytes(Archive::VOICE, EXTRA_VOICES_FILE_ID)` requests.
    extra_voices_pending: u32,
    /// Active while hot-reloading scripts and font sheets after a language switch in Options.
    lang_reload: Option<LangReload>,
    /// Current touch started while a dialogue line was still revealing glyphs.
    touch_started_revealing: bool,
    /// Next frame's touch tap should only finish revealing (never skip a line that just
    /// finished revealing between `TouchPhase::Start` and `TouchPhase::End`).
    touch_reveal_only: bool,
    /// The platform plays the movies ([`Self::set_movie_player`]).
    movie_player: bool,
    dirty: bool,
}

impl<L: Loader> App<L> {
    /// `target` is the format of the surfaces [`Self::render`] will draw to; `hint` tells the
    /// user where the game data should be if it is missing; `seed` drives the scripts'
    /// random numbers; `sound` plays the game's sound (`None`: silent); `store` keeps the
    /// save data (`None`: in memory only); `preferred_language` picks a saved language code
    /// when the source offers overlays.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        target: wgpu::TextureFormat,
        mut loader: L,
        hint: String,
        seed: u32,
        sound: Option<sg0_audio::Controller>,
        store: Option<Box<dyn SaveStore>>,
        preferred_language: Option<String>,
        preferred_voice_language: Option<String>,
    ) -> Self {
        let mut renderer = Renderer::new(device, queue, target);
        let debug = text::Font {
            texture: renderer.upload(
                None,
                text::ATLAS_WIDTH,
                text::ATLAS_HEIGHT,
                &text::atlas_rgba(),
                Filter::Nearest,
            ),
        };
        // Ask for available language overlays first so we apply `preferred_language` before
        // fetching `script` and `system` (zero wasted downloads on remote packs).
        loader.request(Request::Languages);
        let startup = Startup {
            scripts_listed: false,
            voice_languages_listed: false,
            sheet: None,
            font: None,
            wavtable: None,
        };
        let mut app = Self {
            renderer,
            debug,
            batch: QuadBatch::with_capacity(BATCH_CAPACITY),
            state: Some(State::Loading(loader, startup)),
            scripts: Scripts::default(),
            hint,
            seed,
            sound,
            controls: Controls::default(),
            store,
            thumbnails: Thumbnails::default(),
            preferred_language,
            languages: Vec::new(),
            language_index: 0,
            language_request: None,
            preferred_voice_language,
            voice_languages: Vec::new(),
            voice_language_index: 0,
            voice_language_request: None,
            voice_index_pending: 0,
            extra_voices_pending: 0,
            lang_reload: None,
            touch_started_revealing: false,
            touch_reveal_only: false,
            movie_player: false,
            dirty: true,
        };
        app.compose();
        app
    }

    pub fn device(&self) -> &wgpu::Device {
        self.renderer.device()
    }

    pub fn queue(&self) -> &wgpu::Queue {
        self.renderer.queue()
    }

    /// Files loaded and files to load before the game starts, or `None` once it runs or has
    /// stopped on a message. The total is 0 until the archives' indexes arrive.
    pub fn startup(&self) -> Option<(u32, u32)> {
        let Some(State::Loading(_, startup)) = &self.state else {
            return None;
        };
        // Both font sheets.
        const OTHERS: usize = 2;
        let scripts = self.scripts.listed;
        let total = if startup.scripts_listed {
            scripts + OTHERS
        } else {
            0
        };
        let sheets = match (&startup.sheet, &startup.font) {
            (_, Some(_)) => 2,
            (Some(_), None) => 1,
            (None, None) => 0,
        };
        let done = scripts - self.scripts.missing + sheets;
        // INVARIANT: SG0 has a few hundred files to load at startup.
        Some((done as u32, total as u32))
    }

    /// Requests are still loading (the offline capture waits for them before each frame).
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    pub fn is_loading(&self) -> bool {
        match &self.state {
            Some(State::Loading(..)) => true,
            Some(State::Running(game)) => game.scene.pending > 0 || self.lang_reload.is_some(),
            _ => false,
        }
    }

    /// A whole line is shown and waits for the player (the offline capture stops there).
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    pub fn line_ready(&self) -> bool {
        matches!(&self.state, Some(State::Running(game)) if game.scene.line_ready())
    }

    /// Raises flag `index` of the scripts while the game runs (the offline capture's
    /// --flags, to reach screens a fresh save hides).
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    pub fn raise_flag(&mut self, index: usize) {
        if let Some(State::Running(game)) = &mut self.state {
            game.vm.put_flag(index, true);
        }
    }

    /// The game has stopped on a message (missing data, script error).
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    pub fn message(&self) -> Option<&str> {
        match &self.state {
            Some(State::Message(message)) => Some(message),
            _ => None,
        }
    }

    /// Runs `frames` frames of the game (the platform's clock counts them at 60 per second).
    /// Returns whether the screen changed.
    pub fn tick(&mut self, frames: u32) -> bool {
        if self.lang_reload.is_some() {
            return self.redraw_needed();
        }
        if let Some(State::Running(game)) = &mut self.state {
            let Running { scene, vm, screens } = &mut **game;
            if let Some(store) = &mut self.store {
                while let Some(done) = store.poll() {
                    let kept = storage::finish(vm, done);
                    screens.on_save_loaded(vm);
                    Thumbnails::load(kept, scene, &mut self.renderer);
                }
            }
            let store = self.store.as_deref_mut();
            self.thumbnails.poll(scene, &mut self.renderer, store);
            for _ in 0..frames.min(MAX_CATCH_UP) {
                // The slots' time stamps have whole seconds.
                if let (Some(store), 0) = (&self.store, vm.frame_count() % 60) {
                    vm.set_local_time(store.now());
                }
                let mut input = std::mem::take(&mut scene.next);
                input.movie = scene.movies.position();
                let mut pad = self.controls.frame();
                input.held |= pad.held;
                input.pressed |= pad.pressed;
                input.keys_held = pad.keys_held.into();
                input.keys_pressed = pad.keys_pressed.into();
                input.mouse_pressed = pad.mouse_pressed;
                input.wheel = pad.menu.wheel;
                screens.prepare_input(&mut input, &mut pad.menu);
                input.hud_hover = scene.hud.hover_at(pad.menu.pointer)
                    | screens.phone_widget_hover(pad.menu.pointer);
                input.loading = scene.loading();
                input.voices = scene.voices();
                let touch_reveal_only = std::mem::take(&mut self.touch_reveal_only);
                self.dirty |= scene.take_reveal_press(vm, &mut input, touch_reveal_only);
                screens.set_input(pad.menu);
                screens.set_world(scene.backgrounds(), scene.music_status());
                let result = vm.frame_with(
                    &input,
                    &mut self.scripts,
                    &mut |event| scene.handle(event),
                    screens,
                );
                for texture in scene.freed.drain(..) {
                    self.renderer.remove(texture);
                }
                if let Err(error) = result {
                    self.stop(format!("Erreur de script : {error}"));
                    return true;
                }
                if let Some(new_index) = screens.take_voice_language_change()
                    && new_index < self.voice_languages.len()
                    && new_index != self.voice_language_index
                {
                    self.voice_language_index = new_index;
                    let code = self.voice_languages[new_index].code.clone();
                    tracing::info!(%code, "switching voice language");
                    self.voice_language_request = Some(code.clone());
                    scene.extra_voices.clear();
                    scene.loader.set_voice_language(Some(code));
                    if let Some(sound) = &mut scene.sound {
                        sound.stop_voices();
                        self.voice_index_pending += 1;
                        scene.loader.request(Request::Index(Archive::VOICE));
                        scene.pending += 1;
                    }
                }
                if let Some(new_index) = screens.take_language_change()
                    && new_index < self.languages.len()
                    && new_index != self.language_index
                {
                    self.language_index = new_index;
                    let code = self.languages[new_index].code.clone();
                    tracing::info!(%code, "switching language");
                    self.language_request = Some(code.clone());
                    scene.loader.set_language(Some(code));
                    scene.reload_language_surfaces();
                    for texture in scene.freed.drain(..) {
                        self.renderer.remove(texture);
                    }
                    self.scripts = Scripts::default();
                    self.lang_reload = Some(LangReload::default());
                    scene.loader.request(Request::Index(Archive::SCRIPT));
                    scene.loader.request(Request::Index(Archive::SYSTEM));
                    scene.pending += 2;
                    break;
                }
                if let Some(request) = screens.take_music() {
                    scene.music(request);
                }
                if let Some(request) = screens.take_phone_ring() {
                    scene.phone_ring(request);
                }
                screens.take_backlog(vm, &mut scene.backlog);
                if let Some(request) = screens.take_rev() {
                    scene.rev(request);
                }
                if let Some(error) = scene.error.take() {
                    self.stop(format!("{error:#}"));
                    return true;
                }
                // A save point: the scene's picture for the slots written from it on. The game
                // takes it while drawing the frame and lowers the flag at the end (0x48BE50).
                if vm.flag(vars::SF_SAVEPOINT) == Some(true) {
                    vm.put_flag(vars::SF_SAVEPOINT, false);
                    self.thumbnails.capture(scene, &mut self.renderer);
                }
                for i in 0..scene.written.len() {
                    let (kind, slot) = scene.written[i];
                    self.thumbnails
                        .slot_written(kind, slot, scene, &mut self.renderer);
                }
                scene.written.clear();
                if let (Some(request), Some(store)) = (scene.storage.take(), &mut self.store) {
                    let job = storage::job(vm, request);
                    if let Job::Write(blobs) = &job {
                        for (key, bytes) in blobs {
                            if let (Key::Thumbnail(kind, slot), None) = (key, bytes) {
                                Thumbnails::forget(scene, *kind, *slot);
                            }
                        }
                    }
                    store.start(job);
                }
                scene.mouse = (self.controls.mouse_mode(), self.controls.pointer());
                self.dirty |= scene.follow(vm);
                self.dirty |= screens.draw_phone(vm, self.controls.pointer());
                // The menus animate every frame they are drawn.
                if scene.draws_menus() {
                    screens.draw_menus(vm);
                    self.dirty = true;
                }
                if scene.draws_message_box() {
                    screens.draw_message_box(vm);
                    self.dirty = true;
                }
            }
        }
        self.redraw_needed()
    }

    /// Goes on as if the player clicked, without a button (the offline capture). Returns
    /// whether the screen changed.
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    pub fn advance(&mut self) -> bool {
        if let Some(State::Running(game)) = &mut self.state {
            let scene = &mut game.scene;
            self.dirty |= scene.advance();
        }
        self.redraw_needed()
    }

    /// A key went down or up; `code` is its W3C name ("KeyW", "Enter"). Keys the game binds
    /// reach the pad and the keyboard actions; Enter and Space also pick a choice, the
    /// arrows move between them.
    pub fn key(&mut self, code: &str, down: bool) -> bool {
        let Some(action) = Action::of_key(code) else {
            return false;
        };
        let pressed = down && !self.controls.held(action);
        self.controls.key(action, down);
        match action {
            _ if !pressed => self.redraw_needed(),
            Action::ACCEPT => self.accept(),
            Action::UP => self.select(false),
            Action::DOWN => self.select(true),
            _ => self.redraw_needed(),
        }
    }

    /// The pointer is at (`x`, `y`) of a `width` x `height` target, or left it (`None`).
    pub fn point(&mut self, at: Option<(f32, f32)>, width: u32, height: u32) {
        let design = at.and_then(|(x, y)| {
            layout::to_design(layout::letterbox(width, height), x, y).map(|(x, y)| [x, y])
        });
        self.controls.point(design);
    }

    /// A mouse button went down or up where [`Self::point`] last put the pointer. A click on
    /// a choice picks it; the VM takes the others.
    pub fn button(&mut self, button: Button, down: bool) -> bool {
        self.controls.button(button, down);
        if let (Button::Primary, true, Some(State::Running(game)), Some([x, y])) =
            (button, down, &mut self.state, self.controls.pointer())
        {
            self.dirty |= game.scene.click(x, y);
        }
        self.redraw_needed()
    }

    /// A touch contact (`id`, `phase`) at target pixels (`x`, `y`) of a `width` x `height`
    /// surface. Recognizes tap-on-release, vertical scroll drags, horizontal slider drags,
    /// two-finger right-click taps, and pinch zoom.
    pub fn touch(
        &mut self,
        id: u64,
        phase: TouchPhase,
        x: f32,
        y: f32,
        width: u32,
        height: u32,
    ) -> bool {
        let view = layout::letterbox(width, height);
        let Some(design) = layout::to_design_unclamped(view, x, y) else {
            return false;
        };
        let inside = layout::to_design(view, x, y).map(|(dx, dy)| [dx, dy]);
        if phase == TouchPhase::Start && !self.controls.touch_active() {
            self.touch_started_revealing = matches!(
                &self.state,
                Some(State::Running(game)) if game.scene.is_dialogue_revealing(&game.vm)
            );
        }
        let had_click = self.controls.primary_clicked();
        let tapped = self.controls.touch(id, phase, design, inside);
        let picked_choice =
            if let (Some([tx, ty]), Some(State::Running(game))) = (tapped, &mut self.state) {
                let picked = game.scene.click(tx, ty);
                self.dirty |= picked;
                picked
            } else {
                false
            };
        if !had_click
            && self.controls.primary_clicked()
            && self.touch_started_revealing
            && !picked_choice
        {
            self.touch_reveal_only = true;
        }
        if !self.controls.touch_active() {
            self.touch_started_revealing = false;
        }
        self.redraw_needed()
    }

    /// Secondary tap without a pointer (Android Back button / gesture): cancels or opens the
    /// system menu.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn touch_back(&mut self) -> bool {
        self.controls.secondary_tap();
        self.redraw_needed()
    }

    /// Enter or Space: picks the highlighted choice.
    fn accept(&mut self) -> bool {
        if let Some(State::Running(game)) = &mut self.state {
            self.dirty |= game.scene.accept();
        }
        self.redraw_needed()
    }

    /// The platform plays the movies (the web page or native `sg0-movie-native`, when converted
    /// MP4s are available); without one each movie ends as it starts.
    pub fn set_movie_player(&mut self, on: bool) {
        self.movie_player = on;
        if let Some(State::Running(game)) = &mut self.state {
            game.scene.movies.player = on;
        }
    }

    /// What the movie player should do since the last call.
    pub fn take_movie(&mut self) -> Option<crate::movie::MovieCommand> {
        match &mut self.state {
            Some(State::Running(game)) => game.scene.movies.take_command(),
            _ => None,
        }
    }

    /// Current linear movie volume gain from the scripts' config.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn movie_gain(&self) -> f32 {
        match &self.state {
            Some(State::Running(game)) => game.scene.movies.gain(),
            _ => 0.5,
        }
    }

    /// The web movie player shows a frame of the movie started with `serial`, `seconds` into
    /// it. One of a movie stopped since is left out.
    #[cfg(target_arch = "wasm32")]
    pub fn movie_frame(&mut self, serial: u32, source: wgpu::ExternalImageSource, seconds: f64) {
        if let Some(State::Running(game)) = &mut self.state
            && game.scene.movies.wants(serial)
        {
            let movies = &mut game.scene.movies;
            let (texture, _, _) = self.renderer.external_frame(movies.texture(), source);
            movies.frame_shown(texture, seconds);
            self.dirty = true;
        }
    }

    /// The native movie player decoded an NV12 frame of the movie started with `serial`,
    /// `seconds` into it. Uploads both planes directly (`R8Unorm` + `Rg8Unorm`) and reuses
    /// GPU textures when dimensions match.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn movie_frame_nv12(
        &mut self,
        serial: u32,
        width: u32,
        height: u32,
        y: &[u8],
        uv: &[u8],
        seconds: f64,
    ) {
        if let Some(State::Running(game)) = &mut self.state
            && game.scene.movies.wants(serial)
        {
            let movies = &mut game.scene.movies;
            let (y_tex, uv_tex) =
                self.renderer
                    .upload_nv12(movies.nv12_textures(), width, height, y, uv);
            movies.frame_shown_nv12(y_tex, uv_tex, seconds);
            self.dirty = true;
        }
    }

    /// The movie player reached the end of the file, or could not play it.
    pub fn movie_ended(&mut self, failed: bool) {
        if let Some(State::Running(game)) = &mut self.state {
            if failed {
                game.scene.movies.failed();
            } else {
                game.scene.movies.ended();
            }
        }
    }

    /// What the scripts asked of the platform since the last call: quit, swap full screen
    /// and window, or persist the chosen language / voice language.
    pub fn take_request(&mut self) -> Option<HostRequest> {
        if let Some(code) = self.language_request.take() {
            return Some(HostRequest::Language(code));
        }
        if let Some(code) = self.voice_language_request.take() {
            return Some(HostRequest::VoiceLanguage(code));
        }
        match &mut self.state {
            Some(State::Running(game)) => game
                .scene
                .request
                .take()
                .or_else(|| game.screens.take_request()),
            _ => None,
        }
    }

    /// What the display is now (full screen, the window's size), which the options show.
    pub fn set_display(&mut self, display: Display) {
        if let Some(State::Running(game)) = &mut self.state {
            game.screens.set_display(display);
        }
    }

    /// Mouse wheel notches, positive away from the player.
    pub fn wheel(&mut self, notches: i32) {
        self.controls.wheel(notches);
    }

    /// The window lost the focus: nothing stays held.
    pub fn release_all(&mut self) {
        self.controls.release_all();
    }

    /// Arrow keys: move between choices.
    pub fn select(&mut self, down: bool) -> bool {
        if let Some(State::Running(game)) = &mut self.state {
            let scene = &mut game.scene;
            self.dirty |= scene.select(down);
        }
        self.redraw_needed()
    }

    /// A loading result. Returns whether the screen changed.
    pub fn on_loaded(&mut self, loaded: Loaded) -> bool {
        let Loaded { request, result } = loaded;
        let asset = match result {
            Ok(asset) => asset,
            Err(error) => {
                self.failed(request, error);
                return self.redraw_needed();
            }
        };
        match self.state.take() {
            Some(State::Loading(loader, startup)) => {
                self.state = Some(self.load_step(loader, startup, request, asset));
                // The progress shown moves on.
                self.dirty = true;
            }
            Some(State::Running(mut game)) => {
                let scene = &mut game.scene;
                scene.pending = scene.pending.saturating_sub(1);
                match (request, asset) {
                    (Request::Png(archive, id), Asset::Image(image)) => {
                        let texture = self.renderer.upload(
                            None,
                            image.width,
                            image.height,
                            image.pixels(),
                            Filter::Linear,
                        );
                        self.dirty |= if archive == Archive::MASK {
                            scene.mask(id.0 as usize, Some(texture))
                        } else {
                            // Deviation from impacto, which blends every sprite unless a call
                            // site says otherwise: opaque pictures, found at load time, are
                            // drawn without blending (less memory traffic on mobile GPUs).
                            let size = [image.width, image.height];
                            scene.picture(id.0 as i32, texture, size, image.opaque)
                        };
                        scene.loader.recycle(image.rgba);
                    }
                    (Request::Chara(id), Asset::Chara(Chara { sheet, layout })) => {
                        let texture = self.renderer.upload(
                            None,
                            sheet.width,
                            sheet.height,
                            sheet.pixels(),
                            Filter::Linear,
                        );
                        let sprite =
                            Sprite::new(id.0 as i32, texture, layout, sheet.width, sheet.height);
                        self.dirty |= scene.chara(sprite);
                        scene.loader.recycle(sheet.rgba);
                    }
                    (Request::Sheet(archive, id, _), Asset::Blocks(blocks)) => {
                        let texture = self.renderer.upload_blocks(
                            blocks.format,
                            blocks.width,
                            blocks.height,
                            blocks.data(),
                        );
                        let (w, h) = (blocks.width, blocks.height);
                        if !scene.surfaces.loaded(archive, id, texture, w, h) {
                            self.renderer.remove(texture);
                        }
                    }
                    (Request::Sheet(archive, id, _), Asset::Image(image)) => {
                        let texture = self.renderer.upload(
                            None,
                            image.width,
                            image.height,
                            image.pixels(),
                            Filter::Linear,
                        );
                        if !scene
                            .surfaces
                            .loaded(archive, id, texture, image.width, image.height)
                        {
                            self.renderer.remove(texture);
                        }
                        scene.loader.recycle(image.rgba);
                    }
                    (Request::Index(Archive::SCRIPT), Asset::Index(entries))
                        if self.lang_reload.is_some() =>
                    {
                        let count = entries
                            .iter()
                            .map(|e| e.id.0 as usize + 1)
                            .max()
                            .unwrap_or(0);
                        self.scripts.files = std::iter::repeat_with(|| None).take(count).collect();
                        self.scripts.listed = entries.len();
                        self.scripts.missing = entries.len();
                        for entry in &entries {
                            scene
                                .loader
                                .request(Request::Bytes(Archive::SCRIPT, entry.id));
                        }
                        scene.pending += entries.len();
                        if let Some(reload) = &mut self.lang_reload {
                            reload.scripts_listed = true;
                        }
                    }
                    (Request::Index(Archive::SYSTEM), Asset::Index(entries))
                        if self.lang_reload.is_some() =>
                    {
                        match (
                            find(&entries, FONT_SHEETS[0]),
                            find(&entries, FONT_SHEETS[1]),
                        ) {
                            (Some(a), Some(b)) => {
                                scene
                                    .loader
                                    .request(Request::FontSheet(Archive::SYSTEM, a, 0));
                                scene.loader.request(Request::FontSheet(
                                    Archive::SYSTEM,
                                    b,
                                    FONT_A_HEIGHT,
                                ));
                                scene.pending += 2;
                            }
                            _ => {
                                self.lang_reload = None;
                                self.stop(format!(
                                    "system.mpk ne contient pas la police du jeu.\n\n{}",
                                    self.hint
                                ));
                                return self.redraw_needed();
                            }
                        }
                    }
                    (Request::Bytes(Archive::SCRIPT, id), Asset::Bytes(bytes))
                        if self.lang_reload.is_some() =>
                    {
                        if let Some(slot) = self.scripts.files.get_mut(id.0 as usize)
                            && slot.replace(bytes).is_none()
                        {
                            self.scripts.missing -= 1;
                        }
                    }
                    (Request::FontSheet(..), Asset::FontSheet(sheet))
                        if self.lang_reload.is_some() =>
                    {
                        // INVARIANT: guard checked `self.lang_reload.is_some()`.
                        let prev = self.lang_reload.as_mut().and_then(|r| r.sheet.take());
                        match prev {
                            None => {
                                if let Some(reload) = &mut self.lang_reload {
                                    reload.sheet = Some(sheet);
                                }
                            }
                            Some(other) => match self.upload_font(other, sheet) {
                                Ok(font) => {
                                    if let Some(reload) = &mut self.lang_reload {
                                        reload.font = Some(font);
                                    }
                                }
                                Err(message) => {
                                    self.lang_reload = None;
                                    self.stop(message);
                                    return self.redraw_needed();
                                }
                            },
                        }
                    }
                    (Request::Index(Archive::VOICE), Asset::Index(entries)) => {
                        self.voice_index_pending = self.voice_index_pending.saturating_sub(1);
                        // Ignore stale responses if the user already switched voice tracks again.
                        if self.voice_index_pending == 0 {
                            if entries
                                .binary_search_by_key(&EXTRA_VOICES_FILE_ID, |e| e.id)
                                .is_ok()
                            {
                                self.extra_voices_pending += 1;
                                scene
                                    .loader
                                    .request(Request::Bytes(Archive::VOICE, EXTRA_VOICES_FILE_ID));
                                scene.pending += 1;
                            } else {
                                scene.extra_voices.clear();
                            }
                        }
                    }
                    (Request::Bytes(Archive::VOICE, id), Asset::Bytes(bytes))
                        if id == EXTRA_VOICES_FILE_ID =>
                    {
                        self.extra_voices_pending = self.extra_voices_pending.saturating_sub(1);
                        if self.voice_index_pending == 0 && self.extra_voices_pending == 0 {
                            match std::str::from_utf8(&bytes)
                                .map_err(anyhow::Error::from)
                                .and_then(ExtraVoices::parse)
                            {
                                Ok(table) => {
                                    tracing::info!(count = table.len(), "loaded extra voices");
                                    scene.extra_voices = table;
                                }
                                Err(error) => {
                                    tracing::warn!(%error, "ignoring invalid _extra_voices.tsv");
                                    scene.extra_voices.clear();
                                }
                            }
                        }
                    }
                    (Request::Bytes(Archive::SYSTEM, _), Asset::Bytes(bytes)) => {
                        if let Some(sound) = &mut scene.sound {
                            sound.set_table(bytes);
                        }
                    }
                    (Request::Bytes(archive, id), Asset::Bytes(bytes)) => {
                        if let Some(sound) = &mut scene.sound {
                            sound.loaded(archive, id.0, bytes);
                        }
                    }
                    (request, _) => tracing::warn!(?request, "unexpected answer"),
                }
                if let Some(reload) = &mut self.lang_reload
                    && reload.scripts_listed
                    && self.scripts.missing == 0
                    && reload.font.is_some()
                {
                    // INVARIANT: checked `reload.font.is_some()` above.
                    let font = reload.font.take().expect("font checked above");
                    self.lang_reload = None;
                    let old_font = game.scene.set_font(font);
                    self.renderer.remove(old_font);
                    if let Err(error) = game.vm.reload_scripts(&mut self.scripts) {
                        self.stop(format!("Erreur de script : {error}"));
                        return self.redraw_needed();
                    }
                    game.screens.on_language_reloaded(&mut game.vm);
                    if game.scene.draws_menus() {
                        game.screens.draw_menus(&mut game.vm);
                    }
                    if game.scene.draws_message_box() {
                        game.screens.draw_message_box(&game.vm);
                    }
                    self.dirty = true;
                    tracing::info!(
                        code = %self.languages[self.language_index].code,
                        "language reloaded"
                    );
                }
                self.state = Some(State::Running(game));
            }
            other => self.state = other,
        }
        self.redraw_needed()
    }

    fn failed(&mut self, request: Request, error: anyhow::Error) {
        tracing::error!(?request, "{error:#}");
        match &mut self.state {
            Some(State::Running(game)) => {
                let scene = &mut game.scene;
                scene.pending = scene.pending.saturating_sub(1);
                if self.lang_reload.is_some()
                    && matches!(
                        request,
                        Request::Index(..)
                            | Request::Bytes(Archive::SCRIPT, _)
                            | Request::FontSheet(..)
                    )
                {
                    self.lang_reload = None;
                    self.stop(format!(
                        "Impossible de charger la langue choisie.\n\n{}\n\n({error:#})",
                        self.hint
                    ));
                    return;
                }
                match request {
                    Request::Index(Archive::VOICE) => {
                        self.voice_index_pending = self.voice_index_pending.saturating_sub(1);
                        if self.voice_index_pending == 0 {
                            scene.extra_voices.clear();
                        }
                    }
                    Request::Bytes(Archive::VOICE, id) if id == EXTRA_VOICES_FILE_ID => {
                        self.extra_voices_pending = self.extra_voices_pending.saturating_sub(1);
                        if self.voice_index_pending == 0 && self.extra_voices_pending == 0 {
                            scene.extra_voices.clear();
                        }
                    }
                    Request::Png(Archive::MASK, id) => {
                        scene.mask(id.0 as usize, None);
                    }
                    Request::Png(_, id) => scene.picture_failed(id.0 as i32),
                    Request::Chara(id) => scene.chara_failed(id.0 as i32),
                    Request::Sheet(archive, id, _) => scene.surfaces.failed(archive, id),
                    Request::Bytes(archive, id) => {
                        if let Some(sound) = &mut scene.sound {
                            sound.failed(archive, id.0);
                        }
                    }
                    _ => {}
                }
            }
            Some(State::Loading(..)) => {
                let message = format!(
                    "Données du jeu introuvables.\n\n{}\n\n({error:#})",
                    self.hint
                );
                self.stop(message);
            }
            _ => {}
        }
    }

    /// One more piece of the startup arrived.
    fn load_step(
        &mut self,
        mut loader: L,
        mut startup: Startup,
        request: Request,
        asset: Asset,
    ) -> State<L> {
        match (request, asset) {
            (Request::Languages, Asset::Languages(langs)) => {
                let index = self
                    .preferred_language
                    .as_deref()
                    .and_then(|pref| langs.iter().position(|l| l.code == pref))
                    .unwrap_or(0);
                if let Some(chosen) = langs.get(index) {
                    tracing::info!(code = %chosen.code, label = %chosen.label, "selected language");
                    loader.set_language(Some(chosen.code.clone()));
                }
                self.languages = langs;
                self.language_index = index;
                // Asked after `Languages` so pack sources reuse the already-cached manifest.
                loader.request(Request::VoiceLanguages);
                loader.request(Request::Index(Archive::SCRIPT));
                loader.request(Request::Index(Archive::SYSTEM));
            }
            (Request::VoiceLanguages, Asset::VoiceLanguages(voices)) => {
                let index = self
                    .preferred_voice_language
                    .as_deref()
                    .and_then(|pref| voices.iter().position(|l| l.code == pref))
                    .unwrap_or(0);
                if let Some(chosen) = voices.get(index) {
                    tracing::info!(
                        code = %chosen.code,
                        label = %chosen.label,
                        "selected voice language"
                    );
                    loader.set_voice_language(Some(chosen.code.clone()));
                }
                self.voice_languages = voices;
                self.voice_language_index = index;
                startup.voice_languages_listed = true;
            }
            (Request::Index(archive), Asset::Index(entries)) if archive == Archive::SCRIPT => {
                let count = entries
                    .iter()
                    .map(|e| e.id.0 as usize + 1)
                    .max()
                    .unwrap_or(0);
                self.scripts.files = std::iter::repeat_with(|| None).take(count).collect();
                self.scripts.listed = entries.len();
                self.scripts.missing = entries.len();
                for entry in &entries {
                    loader.request(Request::Bytes(Archive::SCRIPT, entry.id));
                }
                startup.scripts_listed = true;
            }
            (Request::Index(archive), Asset::Index(entries)) if archive == Archive::SYSTEM => {
                let find = |name: &str| find(&entries, name);
                match (find(FONT_SHEETS[0]), find(FONT_SHEETS[1])) {
                    (Some(a), Some(b)) => {
                        startup.wavtable = find(WAVTABLE);
                        loader.request(Request::FontSheet(Archive::SYSTEM, a, 0));
                        loader.request(Request::FontSheet(Archive::SYSTEM, b, FONT_A_HEIGHT));
                    }
                    _ => {
                        return State::Message(format!(
                            "system.mpk ne contient pas la police du jeu.\n\n{}",
                            self.hint
                        ));
                    }
                }
            }
            (Request::Bytes(Archive::SCRIPT, id), Asset::Bytes(bytes)) => {
                if let Some(slot) = self.scripts.files.get_mut(id.0 as usize)
                    && slot.replace(bytes).is_none()
                {
                    self.scripts.missing -= 1;
                }
            }
            (Request::FontSheet(..), Asset::FontSheet(sheet)) => match startup.sheet.take() {
                None => startup.sheet = Some(sheet),
                Some(other) => match self.upload_font(other, sheet) {
                    Ok(font) => startup.font = Some(font),
                    Err(message) => return State::Message(message),
                },
            },
            (request, _) => tracing::warn!(?request, "unexpected answer while loading"),
        }
        match startup {
            Startup {
                scripts_listed: true,
                voice_languages_listed: true,
                font: Some(font),
                ..
            } if self.scripts.missing == 0 => {
                match Vm::new(&mut self.scripts, START_SCRIPT, self.seed) {
                    Ok(mut vm) => {
                        tracing::info!("game started");
                        if let Some(store) = &self.store {
                            vm.set_host_storage(true);
                            vm.set_local_time(store.now());
                        }
                        self.dirty = true;
                        let sound = self.sound.take().map(Sound::new);
                        let mut scene = Scene::new(loader, font, self.debug, sound);
                        scene.movies.player = self.movie_player;
                        if let (Some(_), Some(id)) = (&scene.sound, startup.wavtable) {
                            scene.loader.request(Request::Bytes(Archive::SYSTEM, id));
                            scene.pending += 1;
                        }
                        if scene.sound.is_some() {
                            self.voice_index_pending += 1;
                            scene.loader.request(Request::Index(Archive::VOICE));
                            scene.pending += 1;
                        }
                        let mut screens = Screens::default();
                        screens.set_languages(&self.languages, self.language_index);
                        screens
                            .set_voice_languages(&self.voice_languages, self.voice_language_index);
                        State::Running(Box::new(Running { scene, vm, screens }))
                    }
                    Err(error) => State::Message(format!("Erreur de script : {error}")),
                }
            }
            _ => State::Loading(loader, startup),
        }
    }

    /// Puts both font sheets in one coverage texture, one under the other.
    fn upload_font(&mut self, a: Sheet, b: Sheet) -> Result<Font, String> {
        let (a, b) = if a.first_row == 0 { (a, b) } else { (b, a) };
        if a.height != FONT_A_HEIGHT
            || b.first_row != FONT_A_HEIGHT
            || a.width != font::WIDTH
            || b.width != font::WIDTH
        {
            return Err(format!(
                "Police inattendue : {}x{} puis {}x{} pixels.",
                a.width, a.height, b.width, b.height
            ));
        }
        let height = a.height + b.height;
        if height > self.renderer.max_texture_side() {
            return Err(format!(
                "Le GPU n'accepte pas de texture de {height} pixels de haut."
            ));
        }
        let texture = self.renderer.create_coverage(font::WIDTH, height);
        let mut ink = Font::empty_ink();
        for sheet in [&a, &b] {
            self.renderer.write_coverage(
                texture,
                sheet.first_row,
                sheet.width,
                sheet.height,
                &sheet.coverage,
            );
            Font::merge_ink(&mut ink, sheet);
        }
        Ok(Font::new(texture, height, ink))
    }

    fn stop(&mut self, message: String) {
        tracing::error!("{message}");
        self.state = Some(State::Message(message));
        self.dirty = true;
    }

    /// Rebuilds the quads if the scene changed since the last call.
    fn redraw_needed(&mut self) -> bool {
        if self.dirty {
            self.compose();
        }
        std::mem::take(&mut self.dirty)
    }

    /// Draws the current quads to `target`, of `width` x `height` pixels.
    pub fn render(&mut self, target: &wgpu::TextureView, width: u32, height: u32) {
        self.renderer.draw(&self.batch, target, width, height);
    }

    fn compose(&mut self) {
        self.batch.clear();
        let blocks = self.renderer.supports_bc();
        if let Some(State::Running(game)) = &mut self.state {
            let scene = &mut game.scene;
            scene.compose(&mut self.batch, blocks, &game.screens);
            // Render targets the menus drew into for the first time, there from the next
            // frame on.
            while let Some(surface) = scene.surfaces.wanted_target() {
                let (width, height) = menu::target_size(surface);
                let target = self.renderer.create_target(width, height);
                scene.surfaces.set_target(surface, target);
                self.dirty = true;
            }
            return;
        }
        match &self.state {
            Some(State::Running(_)) => {}
            Some(State::Loading(..)) | None => {
                // A few hundred short strings over the whole startup.
                let text = match self.startup() {
                    Some((done, total)) if total > 0 => format!("Chargement... {done} / {total}"),
                    _ => "Chargement...".to_owned(),
                };
                self.debug
                    .text(&mut self.batch, (120.0, 160.0), 4.0, 52, [255; 4], &text);
            }
            Some(State::Message(message)) => {
                self.debug
                    .text(&mut self.batch, (120.0, 160.0), 4.0, 52, [255; 4], message);
            }
        }
    }
}

fn find(entries: &[EntryInfo], name: &str) -> Option<FileId> {
    entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(name))
        .map(|e| e.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_read_loaded_files_and_refuse_missing_ones() {
        let mut scripts = Scripts {
            files: vec![Some(b"abc".to_vec()), None],
            listed: 2,
            missing: 1,
        };
        let mut buf = b"x".to_vec();
        scripts.read(ScriptId(0), &mut buf).unwrap();
        assert_eq!(buf, b"xabc");
        assert!(scripts.read(ScriptId(1), &mut buf).is_err());
        assert!(scripts.read(ScriptId(7), &mut buf).is_err());
    }
}
