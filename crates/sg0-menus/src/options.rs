//! The options screen: `Option`, ported from `Game.exe` (handler 0x4858C0; init 0x453620,
//! update 0x453D70, page reset 0x4527B0, draw 0x452910 and its row widget 0x453700).
//!
//! Four pages, chosen with the tabs on the left, L1/R1 or a click, cross-faded over 32
//! frames: Base (stop skipping at events, TIPS notifications, automatic quick save, full
//! screen, resolution), Text (text speed, auto mode delay, skip mode), Audio (voice, music,
//! effect and movie volumes, voice sync, skip voices) and Voices (a volume and an on/off
//! switch for each of 15 characters, six rows at a time). Up and down pick a row, left and
//! right change it (sliders move while held), the pointer clicks choices and drags sliders.
//! Full screen and resolution only apply on accept or click; leaving the row undoes them.
//!
//! The script opens the screen with `Option(0)`, fades it in with `$W[2147]` (0 to 32),
//! calls `Option(1)` every frame until flag 1830 is set (cancel), resets a page with
//! `Option(4)` after asking, then saves the settings. No sound from here: the game's calls
//! go to an empty function (0x489C20).

use crate::draw::{Alpha, Blend, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::emblem::{Emblem, Which};
use crate::input::{
    self, ACCEPT, CANCEL, DOWN, LEFT, LOCK, MenuInput, NEXT_PAGE, RESET, RIGHT, SHOULDERS, UP, X,
};
use crate::script::{SW_SCREENCT, ScriptVars};
use crate::text;
use impacto_vm::charset::Glyph;
use impacto_vm::save::{ConfigBytes, config};

/// Characters with a voice setting.
pub const VOICES: usize = 15;

/// The settings, in the game's units (`Game.exe` globals 0x2EE7670 to 0x2EE76D0 and the
/// voice arrays at 0x2EE5538 and 0x2EE55C0). Shared with the audio and the save system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Volumes, 0 to 128.
    pub voice_volume: i32,
    pub music_volume: i32,
    pub effect_volume: i32,
    pub movie_volume: i32,
    /// The voice volume copied from `voice_volume` on leaving (0x2EE766C). The sound
    /// update reads `voice_volume` itself, live (0x487D6C).
    pub voice_volume_applied: i32,
    /// Volume of system sounds (0x2EE767C); no row shows it. The sound update overwrites
    /// it with `effect_volume` every frame (0x487A62) and only the silent `SSEplay` reads it.
    pub system_volume: i32,
    /// 256 to 4096: higher is faster.
    pub text_speed: i32,
    /// 256 to 2048: lower is quicker.
    pub auto_delay: i32,
    /// 0 skips read text only, 1 skips everything.
    pub skip_mode: i32,
    /// Advance text with L and R (0x2EE76D0); no row on PC.
    pub lr_advance: i32,
    /// 1: voices wait for each other.
    pub voice_sync: i32,
    /// 1: advancing cuts the voice.
    pub skip_voices: i32,
    /// 1: skipping stops at events.
    pub stop_skip_at_events: i32,
    pub tips_notification: i32,
    /// 0 never, 1 at events, 2 at scenes, 3 both.
    pub auto_quick_save: i32,
    /// Reset to 128 with the base page (0x2EE76C0); no row shows it.
    pub base_extra: i32,
    /// 1 full screen, 0 window; applied on accept.
    pub full_screen: i32,
    /// 0 1024x576, 1 1280x720, 2 1920x1080; applied on accept.
    pub resolution: i32,
    /// What the display uses now (0x2EE53C4, 0x2EE53C8).
    pub full_screen_applied: i32,
    pub resolution_applied: i32,
    /// 1: the music is lowered while a voice plays (0x2EE76A0). No row shows it; the game
    /// sets it at start and keeps it in the system data.
    pub duck_music: i32,
    /// Per character: voice on (1) or off (0), and volume 0 to 128.
    pub voice_on: [i32; VOICES],
    pub voice_volumes: [i32; VOICES],
}

impl Default for Config {
    /// The values of `Option(4)` for every page (`Game.exe` 0x4527B0).
    fn default() -> Self {
        let mut c = Self {
            voice_volume: 0,
            music_volume: 0,
            effect_volume: 0,
            movie_volume: 0,
            voice_volume_applied: 0,
            system_volume: 0,
            text_speed: 0,
            auto_delay: 0,
            skip_mode: 0,
            lr_advance: 0,
            voice_sync: 0,
            skip_voices: 0,
            stop_skip_at_events: 0,
            tips_notification: 0,
            auto_quick_save: 0,
            base_extra: 0,
            full_screen: 0,
            resolution: 0,
            full_screen_applied: 0,
            resolution_applied: 0,
            // Set by the system data's reset (`Game.exe` 0x491A00); `Option(4)` leaves it.
            duck_music: 1,
            voice_on: [0; VOICES],
            voice_volumes: [0; VOICES],
        };
        for page in 0..4 {
            c.reset_page(page);
        }
        c
    }
}

impl Config {
    /// The settings the system data keeps, as `Game.exe` reads them back (0x47A3E0's
    /// load): bytes and words widened. The display settings are not in it: `Option(0)`
    /// takes them from [`Config::full_screen_applied`] and [`Config::resolution_applied`],
    /// which the host fills. Only the first [`VOICES`] of the 33 voice entries have a row.
    pub fn from_bytes(bytes: &ConfigBytes) -> Self {
        let b = &bytes.0;
        let byte = |at: usize| i32::from(b[at]);
        let word = |at: usize| i32::from(u16::from_le_bytes([b[at], b[at + 1]]));
        let [v, o, e] = [config::VOLUMES, config::OPTIONS, config::EXTRA];
        let at = config::WORD_76BC;
        let stop = u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        Self {
            voice_volume_applied: byte(v),
            voice_volume: byte(v + 1),
            music_volume: byte(v + 2),
            effect_volume: byte(v + 3),
            system_volume: byte(v + 4),
            movie_volume: byte(v + 5),
            text_speed: word(config::TEXT_SPEED),
            auto_delay: word(config::AUTO_SPEED),
            voice_sync: byte(o),
            skip_mode: byte(o + 1),
            auto_quick_save: byte(o + 2),
            duck_music: byte(o + 5),
            skip_voices: byte(e + 1),
            tips_notification: byte(e + 2),
            base_extra: byte(e + 4),
            lr_advance: byte(e + 5),
            // The game stores its low byte (0x47A730), so the word stays small.
            stop_skip_at_events: stop as i32,
            voice_on: std::array::from_fn(|k| byte(config::VOICE_ON + k)),
            voice_volumes: std::array::from_fn(|k| byte(config::VOICE_VOLUME + k)),
            ..Self::default()
        }
    }

    /// Writes the settings into `bytes` as `Game.exe` stores them (0x47A730), truncated to
    /// a byte or a word; what [`Config`] does not hold (0x2EE7698, 0x2EE76A4, 0x2EE76A8,
    /// 0x2EE769C, 0x2EE76AC, 0x2EE76B8, 0x2EE76CC, the voices past [`VOICES`]) stays.
    pub fn write_bytes(&self, bytes: &mut ConfigBytes) {
        let b = &mut bytes.0;
        let [v, o, e] = [config::VOLUMES, config::OPTIONS, config::EXTRA];
        // Truncated as the game's byte stores are.
        let bytes_at = [
            (v, self.voice_volume_applied),
            (v + 1, self.voice_volume),
            (v + 2, self.music_volume),
            (v + 3, self.effect_volume),
            (v + 4, self.system_volume),
            (v + 5, self.movie_volume),
            (o, self.voice_sync),
            (o + 1, self.skip_mode),
            (o + 2, self.auto_quick_save),
            (o + 5, self.duck_music),
            (e + 1, self.skip_voices),
            (e + 2, self.tips_notification),
            (e + 4, self.base_extra),
            (e + 5, self.lr_advance),
        ];
        for (at, value) in bytes_at {
            b[at] = value as u8;
        }
        for (at, value) in [
            (config::TEXT_SPEED, self.text_speed),
            (config::AUTO_SPEED, self.auto_delay),
        ] {
            b[at..at + 2].copy_from_slice(&(value as u16).to_le_bytes());
        }
        let stop = u32::from(self.stop_skip_at_events as u8);
        b[config::WORD_76BC..][..4].copy_from_slice(&stop.to_le_bytes());
        for k in 0..VOICES {
            b[config::VOICE_ON + k] = self.voice_on[k] as u8;
            b[config::VOICE_VOLUME + k] = self.voice_volumes[k] as u8;
        }
    }

    /// `Option(4)` on page `page` (`Game.exe` 0x4527B0).
    pub fn reset_page(&mut self, page: usize) {
        match page {
            0 => {
                self.tips_notification = 1;
                self.stop_skip_at_events = 1;
                self.auto_quick_save = 3;
                self.base_extra = 0x80;
            }
            1 => {
                self.text_speed = 0x300;
                self.auto_delay = 0x300;
                self.lr_advance = 0;
                self.skip_mode = 0;
            }
            2 => {
                self.voice_volume = 0x40;
                self.voice_volume_applied = 0x40;
                self.music_volume = 0x40;
                self.effect_volume = 0x40;
                self.system_volume = 0x1E;
                self.movie_volume = 0x40;
                self.voice_sync = 1;
                self.skip_voices = 0;
            }
            3 => {
                self.voice_on = [1; VOICES];
                self.voice_volumes = [128; VOICES];
            }
            _ => {}
        }
    }

    /// The value of setting `item` (rows of [`SETTINGS`]).
    fn value(&self, item: usize) -> i32 {
        match item {
            0 => self.stop_skip_at_events,
            1 => self.tips_notification,
            2 => self.auto_quick_save,
            3 => self.full_screen,
            4 => self.resolution,
            5 => self.text_speed,
            6 => self.auto_delay,
            7 => self.skip_mode,
            8 => self.lr_advance,
            9 => self.voice_volume,
            10 => self.music_volume,
            11 => self.effect_volume,
            12 => self.movie_volume,
            13 => self.voice_sync,
            14 => self.skip_voices,
            v => self.voice_volumes[v - 15],
        }
    }

    fn set(&mut self, item: usize, value: i32) {
        *match item {
            0 => &mut self.stop_skip_at_events,
            1 => &mut self.tips_notification,
            2 => &mut self.auto_quick_save,
            3 => &mut self.full_screen,
            4 => &mut self.resolution,
            5 => &mut self.text_speed,
            6 => &mut self.auto_delay,
            7 => &mut self.skip_mode,
            8 => &mut self.lr_advance,
            9 => &mut self.voice_volume,
            10 => &mut self.music_volume,
            11 => &mut self.effect_volume,
            12 => &mut self.movie_volume,
            13 => &mut self.voice_sync,
            14 => &mut self.skip_voices,
            v => &mut self.voice_volumes[v - 15],
        } = value;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Choice,
    Slider,
    /// A voice: a slider and an on/off switch.
    Voice,
}

/// How a setting moves (`Game.exe` 0x5C92E0: kind, minimum, maximum, direction; a negative
/// direction counts choices from the maximum).
struct Setting {
    kind: Kind,
    min: i32,
    max: i32,
    dir: i32,
}

const fn setting(kind: Kind, min: i32, max: i32, dir: i32) -> Setting {
    Setting {
        kind,
        min,
        max,
        dir,
    }
}

const fn voice() -> Setting {
    setting(Kind::Voice, 0, 128, 1)
}

const SETTINGS: [Setting; 15 + VOICES] = [
    setting(Kind::Choice, 0, 1, -1),
    setting(Kind::Choice, 0, 1, -1),
    setting(Kind::Choice, 0, 3, 1),
    setting(Kind::Choice, 0, 1, -1),
    setting(Kind::Choice, 0, 2, 1),
    setting(Kind::Slider, 256, 4096, 1),
    setting(Kind::Slider, 256, 2048, -1),
    setting(Kind::Choice, 0, 1, 1),
    setting(Kind::Choice, 0, 1, -1),
    setting(Kind::Slider, 0, 128, 1),
    setting(Kind::Slider, 0, 128, 1),
    setting(Kind::Slider, 0, 128, 1),
    setting(Kind::Slider, 0, 128, 1),
    setting(Kind::Choice, 0, 1, -1),
    setting(Kind::Choice, 0, 1, -1),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
    voice(),
];

/// Automatic quick save: choices on screen (scene, event, both, never) and their values.
const QUICK_SAVE_VALUES: [i32; 4] = [2, 1, 3, 0];

/// A row of the screen (`Game.exe` 0x5C8E08, 40 bytes each): its label in `config`, its
/// place, and for choice rows where each choice's highlight and hit area start.
struct Row {
    label: [u16; 4],
    y: u16,
    choices: &'static [[u16; 3]],
}

const ON_OFF: &[[u16; 3]] = &[[806, 840, 108], [964, 996, 126]];
const fn row(sy: u16, y: u16, choices: &'static [[u16; 3]]) -> Row {
    Row {
        label: [1926, sy, 1146, 72],
        y,
        choices,
    }
}

/// Rows 0 to 14; the voice rows are built from [`VOICE_LABEL`].
const ROWS: [Row; 15] = [
    row(1086, 240, ON_OFF),
    row(1158, 384, ON_OFF),
    row(
        1230,
        528,
        &[
            [480, 510, 126],
            [660, 672, 162],
            [820, 864, 102],
            [976, 996, 126],
        ],
    ),
    row(540, 672, &[[658, 606, 288], [940, 924, 198]]),
    row(
        612,
        816,
        &[[558, 558, 162], [750, 750, 162], [942, 942, 180]],
    ),
    row(1446, 240, &[]),
    row(1518, 384, &[]),
    row(1590, 528, &[[768, 768, 180], [982, 1014, 108]]),
    row(1662, 672, ON_OFF),
    row(1734, 240, &[]),
    row(1806, 354, &[]),
    row(1878, 468, &[]),
    row(1950, 582, &[]),
    row(2022, 696, ON_OFF),
    row(2094, 810, ON_OFF),
];
const ROW_X: f32 = 720.0;
/// Voice `k`'s label: portrait then name, 624x78, four to a line of `config` from y 2172;
/// the first cell ("????") is not used.
fn voice_label(k: usize) -> [f32; 4] {
    let cell = k + 1;
    [
        (cell % 4 * 624) as f32,
        (2172 + cell / 4 * 78) as f32,
        624.0,
        78.0,
    ]
}
const VOICE_ROW_Y: f32 = 240.0;
const VOICE_ROW_STEP: f32 = 114.0;
/// Voices hidden until a flag is set: 10, 11 and 12 (`Game.exe` 0x5C9B18).
const VOICE_UNLOCK: [(usize, usize); 3] = [(10, 830), (11, 831), (12, 832)];

/// Rows per page and rows shown at once (`Game.exe` 0x5C8D90, 0x5C8DA0).
const PAGE_ROWS: [usize; 4] = [5, 3, 6, VOICES];
const SHOWN_ROWS: [usize; 4] = [5, 3, 6, 6];
/// The first setting of each page.
const PAGE_FIRST: [usize; 4] = [0, 5, 9, 15];

/// Slider geometry: the bar, its fill (474 px for the whole range), where dragging starts.
const SLIDER_BAR: Rect = Rect::new(2424.0, 54.0, 498.0, 66.0);
const SLIDER_FILL: [f32; 3] = [2436.0, 120.0, 66.0];
const SLIDER_LENGTH: f32 = 474.0;
const SLIDER_START: f32 = 1356.0;

/// The language and voice rows this port adds at the bottom of page 0 when the host offers two
/// options or more (not in `Game.exe`): the page's rows stay 144 px apart with 5 rows, compress
/// to 120 px with 6 rows (text or voice), and to 104 px with 7 rows (text and voice, ending at
/// y = 936 px, well above `FOOTER_TOP = 982.0`).
const COMPACT_STEP_SIX: f32 = 120.0;
const COMPACT_STEP_SEVEN: f32 = 104.0;
const LANGUAGE_SIZE: u32 = 24;
const LANGUAGE_LABEL: &str = "LANGUE / LANGUAGE";
const VOICE_LANGUAGE_LABEL: &str = "VOIX / VOICE";
/// The right end of the names, where the other rows' last choices end.
const LANGUAGE_RIGHT: f32 = ROW_X + 1090.0;
const LANGUAGE_GAP: f32 = 60.0;
/// The font's full stop, drawn small for the leader.
const LEADER_DOT: u16 = 0xC1;
/// The font's space, which also stands for a character it lacks.
const SPACE_GLYPH: u16 = 0x3F;
/// Cells the French patch fills with its letters: another glyph of the same character is
/// preferred, as the unpatched font draws it too.
const PATCH_CELLS: std::ops::RangeInclusive<u16> = 0x118..=0x138;

/// Dynamic text-choice selector row on page 0 (for `LANGUE / LANGUAGE` and `VOIX / VOICE`).
#[derive(Debug)]
struct SelectorRow {
    choices: Vec<Vec<u16>>,
    label: Vec<u16>,
    selected: usize,
    changed: Option<usize>,
    highlight: i32,
}

impl Default for SelectorRow {
    fn default() -> Self {
        Self {
            choices: Vec::new(),
            label: Vec::new(),
            selected: 0,
            changed: None,
            highlight: 256,
        }
    }
}

impl SelectorRow {
    fn is_active(&self) -> bool {
        self.choices.len() > 1
    }

    fn set(&mut self, label: &str, names: &[&str], current: usize) {
        if names.len() < 2 {
            self.choices.clear();
            self.label.clear();
            self.selected = 0;
            self.changed = None;
            return;
        }
        // Built once per call: the names drawn every frame are these glyphs.
        self.choices = names.iter().map(|n| glyphs_of(n)).collect();
        self.label = glyphs_of(label);
        self.selected = current.min(names.len() - 1);
        self.changed = None;
    }

    fn adjust(&mut self, input: &MenuInput) {
        let n = self.choices.len();
        if n < 2 {
            return;
        }
        let mut next = self.selected;
        if input.pressed & LEFT != 0 {
            next = (next + n - 1) % n;
        }
        if input.pressed & RIGHT != 0 {
            next = (next + 1) % n;
        }
        self.choose(next);
    }

    fn choose(&mut self, k: usize) {
        if k < self.choices.len() && k != self.selected {
            self.selected = k;
            self.changed = Some(k);
            self.highlight = 0;
        }
    }

    fn tick_highlight(&mut self) {
        self.highlight = (self.highlight + 16).min(256);
    }
}

/// The footer's "defaults" hint: a tap presses Delete (custom 17), which the script answers
/// with its question and `Option(4)`.
const FOOTER_DEFAULTS: u16 = 1;

/// Set by the screen when the player leaves it.
const SF_OPTIONSCLOSE: usize = 1830;
/// The page shown, for the script.
const SW_OPTIONSPAGE: usize = 2170;

/// The options screen's state.
#[derive(Debug)]
pub struct OptionsMenu {
    page: usize,
    /// The page being cross-faded to; equal to `page` when none.
    next: usize,
    /// -32 to 32: progress of the cross-fade, 0 when none.
    slide: i32,
    /// Row under the cursor on each page, and its place among the shown rows.
    cursor: [usize; 4],
    shown: [usize; 4],
    /// Highlight of each choice row, 0 to 256 after a change.
    highlight: [i32; 15],
    /// Pulse of the cursor bar, 0 to 2.
    pulse: f32,
    /// The slider followed by the pointer.
    drag: Option<usize>,
    tab_hover: Option<usize>,
    voice_hover: Option<usize>,
    /// Voices offered (not locked).
    voice_unlocked: [bool; VOICES],
    emblem: Emblem,
    /// Text and voice language selectors offered by the host (page 0 rows 5 and 6).
    language_row: SelectorRow,
    voice_row: SelectorRow,
}

impl Default for OptionsMenu {
    fn default() -> Self {
        Self {
            page: 0,
            next: 0,
            slide: 0,
            cursor: [0; 4],
            shown: [0; 4],
            highlight: [256; 15],
            pulse: 0.0,
            drag: None,
            tab_hover: None,
            voice_hover: None,
            voice_unlocked: [true; VOICES],
            emblem: Emblem::default(),
            language_row: SelectorRow::default(),
            voice_row: SelectorRow::default(),
        }
    }
}

impl OptionsMenu {
    /// `Option(0)` (`Game.exe` 0x453620): opens on the page last chosen.
    pub fn init(&mut self, vars: &mut impl ScriptVars, config: &mut Config) {
        self.page = self.next;
        self.slide = 0;
        // INVARIANT: page < 4.
        vars.set_work(SW_OPTIONSPAGE, self.page as i32);
        self.highlight = [256; 15];
        self.language_row.highlight = 256;
        self.voice_row.highlight = 256;
        self.voice_unlocked = [true; VOICES];
        for (voice, flag) in VOICE_UNLOCK {
            if !vars.flag(flag) {
                self.voice_unlocked[voice] = false;
            }
        }
        self.drag = None;
        config.full_screen = config.full_screen_applied;
        config.resolution = config.resolution_applied;
    }

    /// `Option(2)` and `Option(3)`: the voice volume takes effect.
    pub fn apply_voice_volume(config: &mut Config) {
        config.voice_volume_applied = config.voice_volume;
    }

    /// `Option(4)`: the shown page back to its defaults.
    pub fn reset_page(&self, config: &mut Config) {
        config.reset_page(self.page);
    }

    /// The languages the host can switch between and the one in use. With two or more,
    /// page 0 gets a language row at its bottom; with one or none, the screen is the game's.
    pub fn set_languages(&mut self, names: &[&str], current: usize) {
        self.language_row.set(LANGUAGE_LABEL, names, current);
        self.clamp_page0_cursor();
    }

    /// The language the player picked since the last call, if any: the host switches to
    /// it.
    pub fn take_language_change(&mut self) -> Option<usize> {
        self.language_row.changed.take()
    }

    /// The voice languages the host can switch between and the one in use. With two or more,
    /// page 0 gets a `VOIX / VOICE` row directly under `LANGUE / LANGUAGE` (or at row 5 when
    /// text languages are absent).
    pub fn set_voice_languages(&mut self, names: &[&str], current: usize) {
        self.voice_row.set(VOICE_LANGUAGE_LABEL, names, current);
        self.clamp_page0_cursor();
    }

    /// The voice language the player picked since the last call, if any: the host switches
    /// to it.
    pub fn take_voice_language_change(&mut self) -> Option<usize> {
        self.voice_row.changed.take()
    }

    fn clamp_page0_cursor(&mut self) {
        let (rows, _) = self.page_rows(0);
        if self.cursor[0] >= rows {
            self.cursor[0] = 0;
            self.shown[0] = 0;
        }
    }

    fn extra_page0_rows(&self) -> usize {
        usize::from(self.language_row.is_active()) + usize::from(self.voice_row.is_active())
    }

    fn language_row_index(&self) -> Option<usize> {
        self.language_row.is_active().then_some(PAGE_ROWS[0])
    }

    fn voice_row_index(&self) -> Option<usize> {
        self.voice_row
            .is_active()
            .then_some(PAGE_ROWS[0] + usize::from(self.language_row.is_active()))
    }

    fn page0_step(&self) -> f32 {
        match self.extra_page0_rows() {
            0 => 144.0,
            1 => COMPACT_STEP_SIX,
            _ => COMPACT_STEP_SEVEN,
        }
    }

    /// Rows of `page`, and how many show at once.
    fn page_rows(&self, page: usize) -> (usize, usize) {
        if page == 0 {
            let extra = self.extra_page0_rows();
            (PAGE_ROWS[0] + extra, SHOWN_ROWS[0] + extra)
        } else {
            (PAGE_ROWS[page], SHOWN_ROWS[page])
        }
    }

    /// The first shown row of the page.
    fn top(&self) -> usize {
        self.cursor[self.page] - self.shown[self.page]
    }

    /// `Option(1)` (`Game.exe` 0x453D70). `hits` are the rectangles of the last draw.
    pub fn update(
        &mut self,
        vars: &mut impl ScriptVars,
        config: &mut Config,
        input: &mut MenuInput,
        hits: &[HitRect],
    ) {
        input.tap_footer_back(hits);
        if input.tap_footer(hits, FOOTER_DEFAULTS) {
            input.pressed |= RESET;
        }
        self.pulse += 0.04;
        if self.pulse > 2.0 {
            self.pulse = 0.0;
        }
        for h in &mut self.highlight {
            *h = (*h + 16).min(256);
        }
        self.language_row.tick_highlight();
        self.voice_row.tick_highlight();
        if self.slide != 0 {
            self.slide += self.slide.signum();
            if self.slide.abs() == 32 {
                self.page = self.next;
                self.slide = 0;
            }
            input.pressed &= !X;
            input.held &= !X;
            return;
        }
        let page = self.page;
        let top = self.top();
        let (page_rows, shown_rows) = self.page_rows(page);
        let rows = page_rows.min(shown_rows);
        self.voice_hover = None;
        if page == 3 {
            self.voice_hover = (0..rows).find(|&r| over(input, hits, 3, r));
        }
        self.tab_hover = (0..4).find(|&t| over(input, hits, 0, t));
        // The game reuses this loop's counter below: 4 when no tab is under the pointer.
        let leftover = self.tab_hover.unwrap_or(4);
        if input.pointer_held {
            if self.drag.is_none() {
                for r in 0..rows {
                    if over(input, hits, 10 + r, 0) {
                        self.drag = match page {
                            1 if r < 2 => Some(5 + r),
                            2 if r < 4 => Some(9 + r),
                            3 => Some(15 + self.cursor[3]),
                            _ => self.drag,
                        };
                        self.drag_to(config, input);
                    }
                }
            }
            if self.drag.is_some() {
                self.drag_to(config, input);
                return;
            }
        } else {
            self.drag = None;
        }
        if input.right_click {
            self.close(vars, config);
            return;
        }
        if !input.click {
            if input.wheel > 0 {
                if page == 3 && top > 0 {
                    self.cursor[3] = top - 1 + leftover;
                    self.shown[3] = leftover;
                }
            } else if input.wheel < 0 {
                if page == 3 && top < VOICES - 6 {
                    self.cursor[3] = top + 1 + leftover;
                    self.shown[3] = leftover;
                }
            } else {
                for r in 0..rows {
                    if over(input, hits, 2, r) && self.shown[page] != r {
                        self.shown[page] = r;
                        self.cursor[page] = top + r;
                    }
                }
            }
        } else if self.clicked(config, input, hits, top, rows) {
            return;
        }
        if input.pressed & CANCEL != 0 {
            self.close(vars, config);
            return;
        }
        if input.pressed & SHOULDERS != 0 {
            if input.pressed & NEXT_PAGE == 0 {
                self.next = (self.next + 3) % 4;
                self.slide = -1;
            } else {
                self.next = (self.next + 1) % 4;
                self.slide = 1;
            }
            return;
        }
        let (cursor, shown) = (&mut self.cursor[page], &mut self.shown[page]);
        if input.repeated & UP != 0 {
            if *cursor == 0 {
                if page != 3 {
                    *cursor = page_rows - 1;
                    *shown = shown_rows - 1;
                }
            } else {
                *cursor -= 1;
                *shown = shown.saturating_sub(1);
            }
            return;
        }
        if input.repeated & DOWN != 0 {
            if *cursor >= page_rows - 1 {
                if page != 3 {
                    *cursor = 0;
                    *shown = 0;
                }
            } else {
                *cursor += 1;
                if *shown < shown_rows - 1 {
                    *shown += 1;
                }
            }
            return;
        }
        if page == 0 {
            if Some(self.cursor[0]) == self.language_row_index() {
                self.language_row.adjust(input);
                config.full_screen = config.full_screen_applied;
                config.resolution = config.resolution_applied;
                return;
            }
            if Some(self.cursor[0]) == self.voice_row_index() {
                self.voice_row.adjust(input);
                config.full_screen = config.full_screen_applied;
                config.resolution = config.resolution_applied;
                return;
            }
        }
        let item = PAGE_FIRST[page] + self.cursor[page];
        self.adjust(item, config, input);
        let display_row = page == 0 && (item == 3 || item == 4);
        if display_row && input.pressed & ACCEPT != 0 {
            apply_display(config);
            return;
        }
        // Moving off the display rows undoes what was not applied.
        if !(page == 0 && item == 3) {
            config.full_screen = config.full_screen_applied;
        }
        if !(page == 0 && item == 4) {
            config.resolution = config.resolution_applied;
        }
    }

    /// The click part of the update; true when the frame is over.
    fn clicked(
        &mut self,
        config: &mut Config,
        input: &MenuInput,
        hits: &[HitRect],
        top: usize,
        rows: usize,
    ) -> bool {
        let page = self.page;
        if let Some(tab) = (0..4).find(|&t| over(input, hits, 0, t)) {
            self.next = tab;
            self.slide = 1;
            return true;
        }
        if page == 0 {
            if let Some(row_idx) = self.language_row_index()
                && let Some(k) = (0..self.language_row.choices.len())
                    .find(|&k| over(input, hits, 10 + row_idx, k))
            {
                self.shown[0] = row_idx;
                self.cursor[0] = row_idx;
                self.language_row.choose(k);
                return true;
            }
            if let Some(row_idx) = self.voice_row_index()
                && let Some(k) =
                    (0..self.voice_row.choices.len()).find(|&k| over(input, hits, 10 + row_idx, k))
            {
                self.shown[0] = row_idx;
                self.cursor[0] = row_idx;
                self.voice_row.choose(k);
                return true;
            }
        }
        for r in 0..rows {
            if page == 0 && r >= PAGE_ROWS[0] {
                continue;
            }
            for (choice, &quick_save) in QUICK_SAVE_VALUES.iter().enumerate() {
                if !over(input, hits, 10 + r, choice) {
                    continue;
                }
                self.shown[page] = r;
                self.cursor[page] = top + r;
                let item = PAGE_FIRST[page] + top + r;
                let s = &SETTINGS[item];
                match s.kind {
                    Kind::Slider | Kind::Voice => self.drag_item(item, config, input),
                    Kind::Choice => {
                        // INVARIANT: choice < 4.
                        let j = choice as i32;
                        let value = if item == 2 {
                            quick_save
                        } else if s.dir > 0 {
                            s.min + j
                        } else if s.dir < 0 {
                            s.max - j
                        } else {
                            0
                        };
                        config.set(item, value);
                        if item == 3 || item == 4 {
                            apply_display(config);
                        }
                    }
                }
                return true;
            }
        }
        for r in 0..rows {
            if over(input, hits, 3, r) {
                self.shown[page] = r;
                self.cursor[page] = top + r;
                if page == 3 {
                    let voice = top + r;
                    config.voice_on[voice] = i32::from(config.voice_on[voice] == 0);
                }
                return true;
            }
        }
        // The arrows scroll the voices by one row. Deviation: the game puts the cursor on
        // shown row 15 (the page's row count, left in its loop counter), off the six rows,
        // and the down arrow can then point past the last voice (in 0x453D70).
        if over(input, hits, 4, 0) {
            if top > 0 {
                self.cursor[page] -= 1;
            }
            return true;
        }
        if over(input, hits, 4, 1) {
            if page == 3 && top < VOICES - 6 {
                self.cursor[3] += 1;
            }
            return true;
        }
        false
    }

    /// Cancel: undoes display changes, applies the voice volume, tells the script.
    fn close(&mut self, vars: &mut impl ScriptVars, config: &mut Config) {
        config.full_screen = config.full_screen_applied;
        config.resolution = config.resolution_applied;
        config.voice_volume_applied = config.voice_volume;
        vars.set_flag(SF_OPTIONSCLOSE, true);
    }

    fn drag_to(&self, config: &mut Config, input: &MenuInput) {
        if let Some(item) = self.drag {
            self.drag_item(item, config, input);
        }
    }

    /// `Game.exe` 0x454E00: the slider under the pointer's x.
    fn drag_item(&self, item: usize, config: &mut Config, input: &MenuInput) {
        let Some([x, _]) = input.pointer else {
            return;
        };
        let s = &SETTINGS[item];
        let t = ((x as i32 - SLIDER_START as i32) as f32 / SLIDER_LENGTH).clamp(0.0, 1.0);
        let span = (s.max - s.min) as f32;
        let value = if s.dir < 1 {
            s.min - (span * (t - 1.0)) as i32
        } else {
            s.min + (span * t) as i32
        };
        config.set(item, value);
    }

    /// `Game.exe` 0x452500: left and right on the setting under the cursor.
    fn adjust(&mut self, item: usize, config: &mut Config, input: &MenuInput) {
        if item >= 15 && !self.voice_unlocked[item - 15] {
            return;
        }
        let s = &SETTINGS[item];
        let voice_on = item >= 15 && config.voice_on[item - 15] != 0;
        let step = match s.kind {
            Kind::Choice => {
                let mut d = 0;
                if input.pressed & LEFT != 0 {
                    d = -s.dir;
                }
                if input.pressed & RIGHT != 0 {
                    d = s.dir;
                }
                d
            }
            Kind::Slider | Kind::Voice if s.kind == Kind::Slider || voice_on => {
                let mut d = 0;
                if input.held & LEFT != 0 {
                    d = -(s.max - s.min) / 100;
                }
                if input.held & RIGHT != 0 {
                    d = (s.max - s.min) / 100;
                }
                d * s.dir
            }
            _ => 0,
        };
        if step != 0 {
            let value = config.value(item);
            let next = if item == 2 {
                // Never, event, scene, both on the screen's left to right order.
                let order = [0, 2, 1, 3];
                let place = order.iter().position(|&v| v == value).unwrap_or(0);
                // INVARIANT: place < 4, step is 1 or -1.
                order[(place as i32 + step).rem_euclid(4) as usize]
            } else {
                value + step
            };
            let next = match s.kind {
                // Choices wrap around.
                Kind::Choice if next < s.min => s.max,
                Kind::Choice if next > s.max => s.min,
                Kind::Choice => next,
                _ => next.clamp(s.min, s.max),
            };
            if item < 15 {
                self.highlight[item] = 0;
            }
            config.set(item, next);
        }
        if s.kind == Kind::Voice && input.pressed & (ACCEPT | LOCK) != 0 {
            let v = &mut config.voice_on[item - 15];
            *v = i32::from(*v == 0);
        }
    }

    /// `Game.exe` 0x452910: the page, cross-faded while it changes, at the fade in
    /// [`SW_SCREENCT`]. Registers the hit rectangles.
    pub fn draw(&mut self, vars: &impl ScriptVars, config: &Config, out: &mut DrawList) {
        let count = vars.work(SW_SCREENCT);
        let a8 = count * 8;
        out.push(DrawCmd::Masked {
            surface: Surface::CONFIG,
            src: Rect::new(0.0, 0.0, 1920.0, 1080.0),
            mask: Surface::CONFIG,
            mask_at: [0.0, 1086.0],
            dst: [0.0, 0.0],
            color: 0xFF_FFFF,
            level: a8 + 16,
            range: 16,
            blend: Blend::Alpha,
        });
        let content = if a8 < 0xC1 { 0 } else { count * 32 - 0x300 };
        let content = (32 - self.slide.abs()) * content * 8 / 256;
        self.draw_page(self.page, config, content, out);
        let which = |page| {
            if page == 3 {
                Which::Voices
            } else {
                Which::Options
            }
        };
        self.emblem.draw(out, which(self.page), content);
        for (tab, y) in [60.0, 240.0, 420.0, 600.0].into_iter().enumerate() {
            // INVARIANT: tab < 4.
            out.hit(0, tab as u16, Rect::new(172.0, y, 472.0, 145.0));
        }
        // The footer's "defaults" and "back" hints, for touch screens.
        input::footer_hint(out, FOOTER_DEFAULTS, 1336.0, 1528.0);
        input::footer_back(out, 1690.0);
        if let Some(tab) = self.tab_hover.take() {
            let glow = Rect::new(2496.0, 2172.0, 576.0, 264.0);
            out.sprite(Surface::CONFIG, glow, 108.0, tab as f32 * 180.0, 256);
        }
        if self.page != self.next {
            let other = self.slide.abs() * a8 * 8 / 256;
            self.draw_page(self.next, config, other, out);
            self.emblem.draw(out, which(self.next), other);
        }
    }

    fn draw_page(&mut self, page: usize, config: &Config, alpha: Alpha, out: &mut DrawList) {
        let title_x = if page == 3 { 2418.0 } else { 1932.0 };
        let title = Rect::new(title_x, [0.0, 180.0, 360.0, 360.0][page], 492.0, 180.0);
        out.sprite(
            Surface::CONFIG,
            title,
            162.0,
            [42.0, 222.0, 402.0, 582.0][page],
            alpha,
        );
        let heading = Rect::new(1932.0, [726.0, 816.0, 906.0, 996.0][page], 792.0, 90.0);
        out.sprite(Surface::CONFIG, heading, 708.0, 84.0, alpha);
        let slider = |v: i32, min: f32, span: f32| (v as f32 - min) / span;
        match page {
            0 => {
                self.row(out, 0, 0, alpha, 1 - config.stop_skip_at_events, 0.0, false);
                self.row(out, 1, 1, alpha, 1 - config.tips_notification, 0.0, false);
                let place = QUICK_SAVE_VALUES
                    .iter()
                    .position(|&v| v == config.auto_quick_save);
                // INVARIANT: place < 4.
                let choice = place.map_or(0, |p| p as i32);
                self.row(out, 2, 2, alpha, choice, 0.0, false);
                self.row(out, 3, 3, alpha, 1 - config.full_screen, 0.0, false);
                self.row(out, 4, 4, alpha, config.resolution, 0.0, false);
                if let Some(row_idx) = self.language_row_index() {
                    self.draw_selector_row(&self.language_row, row_idx, out, alpha);
                }
                if let Some(row_idx) = self.voice_row_index() {
                    self.draw_selector_row(&self.voice_row, row_idx, out, alpha);
                }
            }
            1 => {
                let speed = slider(config.text_speed, 256.0, 3840.0);
                self.row(out, 0, 5, alpha, 0, speed, false);
                let delay = 1.0 - slider(config.auto_delay, 256.0, 1792.0);
                self.row(out, 1, 6, alpha, 0, delay, false);
                self.row(out, 2, 7, alpha, config.skip_mode, 0.0, false);
            }
            2 => {
                let volumes = [
                    config.voice_volume,
                    config.music_volume,
                    config.effect_volume,
                    config.movie_volume,
                ];
                for (r, v) in volumes.into_iter().enumerate() {
                    self.row(out, r, 9 + r, alpha, 0, v as f32 / 128.0, false);
                }
                self.row(out, 4, 13, alpha, 1 - config.voice_sync, 0.0, false);
                self.row(out, 5, 14, alpha, 1 - config.skip_voices, 0.0, false);
            }
            _ => {
                let top = self.cursor[3] - self.shown[3];
                if top != 0 {
                    let up = Rect::new(2928.0, 54.0, 108.0, 42.0);
                    out.sprite(Surface::CONFIG, up, 1206.0, 192.0, alpha);
                    out.hit(4, 0, Rect::new(1206.0, 192.0, 108.0, 42.0));
                }
                if top + 1 < VOICES - 5 {
                    let down = Rect::new(2928.0, 96.0, 108.0, 42.0);
                    out.sprite(Surface::CONFIG, down, 1206.0, 888.0, alpha);
                    out.hit(4, 1, Rect::new(1206.0, 888.0, 108.0, 42.0));
                }
                for r in 0..6 {
                    let k = top + r;
                    let off = config.voice_on[k] == 0 || !self.voice_unlocked[k];
                    let v = config.voice_volumes[k] as f32 / 128.0;
                    self.row(out, r, 15 + k, alpha, 0, v, off);
                }
            }
        }
        // The cursor bar pulses over 50 frames.
        let pulse = if self.pulse > 1.0 {
            2.0 - self.pulse
        } else {
            self.pulse
        };
        let step = match page {
            0 => self.page0_step(),
            1 => 144.0,
            _ => 114.0,
        };
        let bar = Rect::new(2424.0, 0.0, 558.0, 48.0);
        let y = self.shown[page] as f32 * step + 264.0;
        out.sprite(
            Surface::CONFIG,
            bar,
            642.0,
            y,
            (alpha as f32 * pulse) as Alpha,
        );
    }

    /// `Game.exe` 0x453700: a row of the page.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &mut self,
        out: &mut DrawList,
        r: usize,
        item: usize,
        alpha: Alpha,
        choice: i32,
        value: f32,
        off: bool,
    ) {
        let color = if off { 0x66_6666 } else { 0xFF_FFFF };
        let (label, y, choices) = if item < 15 {
            let row = &ROWS[item];
            let y = if item < PAGE_ROWS[0] && self.extra_page0_rows() > 0 {
                ROWS[0].y as f32 + self.page0_step() * item as f32
            } else {
                f32::from(row.y)
            };
            (row.label.map(f32::from), y, row.choices)
        } else {
            let y = VOICE_ROW_Y + VOICE_ROW_STEP * r as f32;
            (voice_label(item - 15), y, &[][..])
        };
        let h = label[3];
        let kind = SETTINGS[item].kind;
        if kind == Kind::Choice {
            if let Some(c) = usize::try_from(choice).ok().and_then(|c| choices.get(c)) {
                out.push(DrawCmd::Masked {
                    surface: Surface::CONFIG,
                    src: Rect::new(2424.0, 192.0, 168.0, 120.0),
                    mask: Surface::CONFIG,
                    mask_at: [2592.0, 192.0],
                    dst: [ROW_X + f32::from(c[0]), y - 18.0],
                    color,
                    level: self.highlight[item] + 16,
                    range: 16,
                    blend: Blend::Alpha,
                });
            }
        } else {
            out.sprite(Surface::CONFIG, SLIDER_BAR, ROW_X + 624.0, y + 6.0, alpha);
            let [sx, sy, sh] = SLIDER_FILL;
            let fill = Rect::new(sx, sy, (value * SLIDER_LENGTH) as i32 as f32, sh);
            out.push(DrawCmd::Sprite {
                surface: Surface::CONFIG,
                src: fill,
                dst: Rect::new(ROW_X + 636.0, y + 6.0, fill.w, fill.h),
                color,
                alpha,
                blend: Blend::Add,
            });
            if item >= 15 && off {
                let cut = Rect::new(2424.0, 312.0, 498.0, 40.0);
                out.sprite(Surface::CONFIG, cut, ROW_X + 624.0, y + 18.0, alpha);
            }
        }
        if item >= 15 {
            let portrait = Rect::new(label[0], label[1], 90.0, h);
            out.tinted(Surface::CONFIG, portrait, ROW_X, y, color, alpha);
            let name = Rect::new(label[0] + 90.0, label[1], label[2] - 90.0, h);
            out.sprite(Surface::CONFIG, name, ROW_X + 90.0, y, alpha);
            if self.voice_hover == Some(r) {
                let ring = Rect::new(2760.0, 192.0, 90.0, 90.0);
                out.sprite(Surface::CONFIG, ring, ROW_X - 6.0, y - 6.0, 256);
                self.voice_hover = None;
            }
        } else {
            let src = Rect::new(label[0], label[1], label[2], h);
            out.tinted(Surface::CONFIG, src, ROW_X, y, color, alpha);
        }
        // INVARIANT: r < 7, choices < 4.
        let r16 = r as u16;
        out.hit(2, r16, Rect::new(ROW_X, y + 6.0, 1126.0, h - 12.0));
        if item >= 15 {
            out.hit(3, r16, Rect::new(ROW_X + 6.0, y + 6.0, 66.0, 66.0));
        }
        if !off {
            let layer = 10 + r as u8;
            if kind == Kind::Choice {
                for (j, c) in choices.iter().enumerate() {
                    let rect =
                        Rect::new(ROW_X + f32::from(c[1]), y + 6.0, f32::from(c[2]), h - 12.0);
                    out.hit(layer, j as u16, rect);
                }
            } else {
                out.hit(layer, 0, Rect::new(1344.0, y + 6.0, 498.0, h - 12.0));
            }
        }
    }

    /// A dynamic selector row (`LANGUE / LANGUAGE` or `VOIX / VOICE`), laid out as the choice
    /// rows are: the label on the left in the game's font, the names ending where the other
    /// rows' choices end, the oval over the one in use, a hit rectangle for the row and each name.
    fn draw_selector_row(
        &self,
        selector: &SelectorRow,
        row_index: usize,
        out: &mut DrawList,
        alpha: Alpha,
    ) {
        let y = ROWS[0].y as f32 + self.page0_step() * row_index as f32;
        // Text in the 1280x720 space, a 36-pixel line centred in the 72-pixel row.
        let text_y = ((y + 18.0) / 1.5) as i32;
        let at = |x: f32| [(x / 1.5) as i32, text_y];
        // The labels of `config` start 14 pixels into their row.
        let label_end = text::draw_glyphs(
            out,
            &selector.label,
            at(ROW_X + 14.0),
            LANGUAGE_SIZE,
            0xFF_FFFF,
            alpha,
        );
        // INVARIANT: row_index is 5 or 6.
        let layer = (10 + row_index) as u8;
        let total_w: f32 = selector
            .choices
            .iter()
            .map(|name| glyphs_width(name) as f32 * 1.5)
            .sum();
        let gaps = selector.choices.len().saturating_sub(1) as f32;
        let min_left = label_end as f32 * 1.5 + 36.0;
        let available = (LANGUAGE_RIGHT - min_left).max(0.0);
        let gap = if gaps > 0.0 {
            ((available - total_w) / gaps).clamp(24.0, LANGUAGE_GAP)
        } else {
            LANGUAGE_GAP
        };
        let hit_pad = (gap / 2.0 - 4.0).clamp(4.0, 12.0);
        let mut right = LANGUAGE_RIGHT;
        for (k, name) in selector.choices.iter().enumerate().rev() {
            let w = glyphs_width(name) as f32 * 1.5;
            let left = right - w;
            if k == selector.selected {
                out.push(DrawCmd::Masked {
                    surface: Surface::CONFIG,
                    src: Rect::new(2424.0, 192.0, 168.0, 120.0),
                    mask: Surface::CONFIG,
                    mask_at: [2592.0, 192.0],
                    dst: [left + w / 2.0 - 84.0, y - 18.0],
                    color: 0xFF_FFFF,
                    level: selector.highlight + 16,
                    range: 16,
                    blend: Blend::Alpha,
                });
            }
            text::draw_glyphs(out, name, at(left), LANGUAGE_SIZE, 0xFF_FFFF, alpha);
            // INVARIANT: a handful of languages.
            let hit = Rect::new(left - hit_pad, y + 6.0, w + 2.0 * hit_pad, 60.0);
            out.hit(layer, k as u16, hit);
            right = left - gap;
        }
        // The dotted leader up to the names, as the other labels draw it.
        let names_left = ((right + gap) / 1.5) as i32;
        let mut dot = label_end + 8;
        while dot + 6 < names_left - 12 {
            let at = [dot, text_y + LANGUAGE_SIZE as i32 - 13];
            text::draw_glyphs(out, &[LEADER_DOT], at, 11, 0xFF_FFFF, alpha);
            dot += 6;
        }
        let row = Rect::new(ROW_X, y + 6.0, 1126.0, 60.0);
        out.hit(2, row_index as u16, row);
    }

    /// The cursor bar pulses and the emblem turns.
    pub fn is_animating(&self) -> bool {
        true
    }
}

/// Full screen and resolution take effect (`Game.exe` 0x454BF2, then 0x4906F0 resizes).
fn apply_display(config: &mut Config) {
    config.full_screen_applied = config.full_screen;
    config.resolution_applied = config.resolution;
}

/// `name` in glyphs of the main font, as the scripts write Latin text: fullwidth cells from
/// 0x80, the space 0x3F. A character the font lacks draws as a space.
fn glyphs_of(name: &str) -> Vec<u16> {
    name.chars()
        .map(|c| {
            if c == ' ' {
                return SPACE_GLYPH;
            }
            let cells = || {
                (0x80..impacto_vm::charset::GLYPH_COUNT as u16)
                    .filter(move |&g| impacto_vm::charset::glyph(g) == Some(Glyph::Char(c)))
            };
            cells()
                .find(|g| !PATCH_CELLS.contains(g))
                .or_else(|| cells().next())
                .unwrap_or(SPACE_GLYPH)
        })
        .collect()
}

/// The width of `glyphs` at the language row's size, in the 1280x720 space.
fn glyphs_width(glyphs: &[u16]) -> u32 {
    glyphs
        .iter()
        .map(|&g| (text::glyph_width(g) * LANGUAGE_SIZE) >> 5)
        .sum()
}

fn over(input: &MenuInput, hits: &[HitRect], layer: usize, index: usize) -> bool {
    // INVARIANT: layers and indices here are small.
    input.over(hits, layer as u8, index as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;

    #[test]
    fn the_system_data_defaults_are_the_options_defaults() {
        assert_eq!(
            Config::from_bytes(&ConfigBytes::default()),
            Config::default()
        );
    }

    #[test]
    fn settings_go_into_the_bytes_and_back_leaving_the_rest() {
        let mut config = Config {
            music_volume: 100,
            text_speed: 0x0A00,
            auto_quick_save: 2,
            stop_skip_at_events: 0,
            ..Config::default()
        };
        config.voice_on[14] = 0;
        config.voice_volumes[3] = 7;
        let mut bytes = ConfigBytes::default();
        bytes.0[config::VOICE_ON + 20] = 0;
        bytes.0[config::WORD_76CC] = 9;
        config.write_bytes(&mut bytes);
        assert_eq!(Config::from_bytes(&bytes), config);
        assert_eq!(bytes.0[config::VOICE_ON + 20], 0, "past the rows");
        assert_eq!(bytes.0[config::WORD_76CC], 9);
    }

    fn open() -> (OptionsMenu, Vars, Config) {
        let mut vars = Vars::new();
        let mut config = Config::default();
        let mut menu = OptionsMenu::default();
        menu.init(&mut vars, &mut config);
        (menu, vars, config)
    }

    fn keys(menu: &mut OptionsMenu, vars: &mut Vars, config: &mut Config, input: MenuInput) {
        let mut input = input;
        menu.update(vars, config, &mut input, &[]);
    }

    fn pressed(bits: u32) -> MenuInput {
        MenuInput {
            pressed: bits,
            repeated: bits,
            ..MenuInput::default()
        }
    }

    fn drawn(menu: &mut OptionsMenu, vars: &mut Vars, config: &Config) -> DrawList {
        vars.set_work(SW_SCREENCT, 32);
        let mut list = DrawList::with_capacity(256);
        menu.draw(vars, config, &mut list);
        list
    }

    /// A tap on hit `(layer, index)` of the screen as drawn now.
    fn tap(
        menu: &mut OptionsMenu,
        vars: &mut Vars,
        config: &mut Config,
        (layer, index): (u8, u16),
    ) -> MenuInput {
        let list = drawn(menu, vars, config);
        let mut input = input::tap_on(list.hits(), layer, index);
        menu.update(vars, config, &mut input, list.hits());
        input
    }

    #[test]
    fn a_finger_alone_sets_choices_turns_pages_asks_for_defaults_and_leaves() {
        let (mut menu, mut vars, mut config) = open();
        // Row 0's second choice, "no".
        tap(&mut menu, &mut vars, &mut config, (10, 1));
        assert_eq!(config.stop_skip_at_events, 0);
        let footer = (input::LAYER_FOOTER, FOOTER_DEFAULTS);
        let pressed = tap(&mut menu, &mut vars, &mut config, footer).pressed;
        assert_ne!(pressed & RESET, 0, "Delete, for the script's question");
        tap(&mut menu, &mut vars, &mut config, (0, 1));
        for _ in 0..32 {
            keys(&mut menu, &mut vars, &mut config, MenuInput::default());
        }
        assert_eq!(menu.page, 1);
        let back = (input::LAYER_FOOTER, input::FOOTER_BACK);
        tap(&mut menu, &mut vars, &mut config, back);
        assert!(vars.flag(SF_OPTIONSCLOSE));
    }

    #[test]
    fn one_language_leaves_the_games_screen() {
        let (mut game, mut vars, config) = open();
        let (mut one, ..) = open();
        one.set_languages(&["ENGLISH"], 0);
        let (a, b) = (
            drawn(&mut game, &mut vars, &config),
            drawn(&mut one, &mut vars, &config),
        );
        assert_eq!(a.cmds(), b.cmds());
        assert_eq!(a.hits(), b.hits());
        keys(&mut one, &mut vars, &mut config.clone(), pressed(UP));
        assert_eq!(
            one.cursor[0],
            PAGE_ROWS[0] - 1,
            "up wraps to the game's last row"
        );
    }

    #[test]
    fn the_language_row_picks_with_left_right_and_clicks() {
        let (mut menu, mut vars, mut config) = open();
        menu.set_languages(&["ENGLISH", "FRANÇAIS"], 0);
        for _ in 0..5 {
            keys(&mut menu, &mut vars, &mut config, pressed(DOWN));
        }
        let before = config.clone();
        keys(&mut menu, &mut vars, &mut config, pressed(LEFT));
        assert_eq!(menu.take_language_change(), Some(1), "wraps");
        assert_eq!(menu.take_language_change(), None, "taken once");
        assert_eq!(config, before, "no setting moves");
        let list = drawn(&mut menu, &mut vars, &config);
        let english = list.hits().iter().find(|h| h.layer == 15 && h.index == 0);
        let r = english.expect("each name has a hit rectangle").rect;
        let mut click = MenuInput {
            click: true,
            pointer: Some([r.x + 1.0, r.y + 1.0]),
            ..MenuInput::default()
        };
        menu.update(&mut vars, &mut config, &mut click, list.hits());
        assert_eq!(menu.take_language_change(), Some(0));
    }

    #[test]
    fn six_rows_with_voice_only_uses_120px_step_and_handles_keys_and_taps() {
        let (mut menu, mut vars, mut config) = open();
        menu.set_voice_languages(&["FRANCAIS", "JAPONAIS"], 0);
        assert_eq!(menu.page_rows(0), (6, 6));
        assert_eq!(menu.page0_step(), 120.0);
        // Navigate down 5 times to land on VOIX / VOICE (row 5).
        for _ in 0..5 {
            keys(&mut menu, &mut vars, &mut config, pressed(DOWN));
        }
        assert_eq!(menu.cursor[0], 5);
        keys(&mut menu, &mut vars, &mut config, pressed(RIGHT));
        assert_eq!(menu.take_voice_language_change(), Some(1));
        assert_eq!(menu.take_voice_language_change(), None);
        // Tap back on choice 0 (layer 15, index 0).
        tap(&mut menu, &mut vars, &mut config, (15, 0));
        assert_eq!(menu.take_voice_language_change(), Some(0));
    }

    #[test]
    fn seven_rows_with_language_and_voice_do_not_overlap_and_clear_footer() {
        let (mut menu, mut vars, mut config) = open();
        menu.set_languages(&["FRANCAIS", "ENGLISH"], 0);
        menu.set_voice_languages(&["FRANCAIS", "JAPONAIS"], 0);
        assert_eq!(menu.page_rows(0), (7, 7));
        assert_eq!(menu.page0_step(), 104.0);

        let list = drawn(&mut menu, &mut vars, &config);
        let row_hits: Vec<_> = (0..7u16)
            .map(|r| {
                list.hits()
                    .iter()
                    .find(|h| h.layer == 2 && h.index == r)
                    .expect("each of the 7 rows registers a row hit rect")
                    .rect
            })
            .collect();
        for pair in row_hits.windows(2) {
            assert!(
                pair[0].y + pair[0].h < pair[1].y,
                "row hit rects must not overlap: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }
        // Last row bottom (y = 864, h = 72 -> 936) and hit bottom must stay above FOOTER_TOP (982).
        let last = row_hits[6];
        assert_eq!(last.y, 864.0 + 6.0);
        assert!(last.y + last.h < 982.0);

        // Keyboard UP from row 0 wraps to row 6 (VOIX / VOICE).
        keys(&mut menu, &mut vars, &mut config, pressed(UP));
        assert_eq!(menu.cursor[0], 6);
        keys(&mut menu, &mut vars, &mut config, pressed(LEFT));
        assert_eq!(menu.take_voice_language_change(), Some(1));
        assert_eq!(menu.take_language_change(), None);

        // Touch/click on language choice 1 (layer 15, index 1) and voice choice 0 (layer 16, index 0).
        tap(&mut menu, &mut vars, &mut config, (15, 1));
        assert_eq!(menu.take_language_change(), Some(1));
        assert_eq!(menu.cursor[0], 5);

        tap(&mut menu, &mut vars, &mut config, (16, 0));
        assert_eq!(menu.take_voice_language_change(), Some(0));
        assert_eq!(menu.cursor[0], 6);
    }

    #[test]
    fn three_voice_choices_fit_with_clear_margins_and_cycle_cleanly() {
        let (mut menu, mut vars, mut config) = open();
        menu.set_languages(&["FRANCAIS", "ENGLISH"], 0);
        menu.set_voice_languages(&["FR TOUT", "FRANCAIS", "JAPONAIS"], 0);

        let list = drawn(&mut menu, &mut vars, &config);
        let label_end_x =
            ROW_X + 14.0 + glyphs_width(&glyphs_of(VOICE_LANGUAGE_LABEL)) as f32 * 1.5;
        let voice_hits: Vec<Rect> = (0..3u16)
            .map(|k| {
                list.hits()
                    .iter()
                    .find(|h| h.layer == 16 && h.index == k)
                    .expect("each of the 3 voice choices registers a hit rect")
                    .rect
            })
            .collect();
        // First choice starts well after `VOIX / VOICE`, leaving visible dotted-leader space.
        assert!(
            voice_hits[0].x > label_end_x + 80.0,
            "first voice choice ({}) too close to label end ({label_end_x})",
            voice_hits[0].x
        );
        // All 3 choice hit rects are strictly ordered left-to-right with zero overlap.
        for pair in voice_hits.windows(2) {
            assert!(
                pair[0].x + pair[0].w < pair[1].x,
                "voice choice hit rects overlap: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }

        // Cycle 0 -> 1 -> 2 -> 0 with RIGHT, then 0 -> 2 with LEFT.
        keys(&mut menu, &mut vars, &mut config, pressed(UP));
        assert_eq!(menu.cursor[0], 6);
        keys(&mut menu, &mut vars, &mut config, pressed(RIGHT));
        assert_eq!(menu.take_voice_language_change(), Some(1));
        keys(&mut menu, &mut vars, &mut config, pressed(RIGHT));
        assert_eq!(menu.take_voice_language_change(), Some(2));
        keys(&mut menu, &mut vars, &mut config, pressed(RIGHT));
        assert_eq!(menu.take_voice_language_change(), Some(0));
        keys(&mut menu, &mut vars, &mut config, pressed(LEFT));
        assert_eq!(menu.take_voice_language_change(), Some(2));

        // Direct tap on the middle choice (`FRANCAIS`, index 1).
        tap(&mut menu, &mut vars, &mut config, (16, 1));
        assert_eq!(menu.take_voice_language_change(), Some(1));
    }

    #[test]
    fn language_names_take_the_fonts_latin_cells() {
        let text: String = glyphs_of("FRANÇAIS ok")
            .iter()
            .map(|&g| match impacto_vm::charset::glyph(g) {
                Some(Glyph::Char(c)) => c,
                _ => '?',
            })
            .collect();
        assert_eq!(text, "FRANÇAIS ok");
        assert!(glyphs_of("Ç").iter().all(|g| !PATCH_CELLS.contains(g)));
    }

    #[test]
    fn defaults_are_the_games() {
        let c = Config::default();
        assert_eq!((c.text_speed, c.auto_delay), (0x300, 0x300));
        assert_eq!(
            (c.voice_volume, c.music_volume, c.system_volume),
            (64, 64, 30)
        );
        assert_eq!(c.auto_quick_save, 3);
        assert_eq!(c.voice_volumes, [128; VOICES]);
    }

    #[test]
    fn choices_wrap_and_quick_save_follows_the_screen_order() {
        let (mut menu, mut vars, mut config) = open();
        menu.cursor[0] = 2;
        menu.shown[0] = 2;
        // 3 (both) is the third choice; right goes to the fourth, never (0).
        keys(&mut menu, &mut vars, &mut config, pressed(RIGHT));
        assert_eq!(config.auto_quick_save, 0);
        keys(&mut menu, &mut vars, &mut config, pressed(RIGHT));
        assert_eq!(config.auto_quick_save, 2, "wraps to scene");
        assert_eq!(menu.highlight[2], 0);
    }

    #[test]
    fn sliders_move_a_hundredth_per_held_frame() {
        let (mut menu, mut vars, mut config) = open();
        menu.page = 1;
        menu.next = 1;
        let held = MenuInput {
            held: RIGHT,
            ..MenuInput::default()
        };
        keys(&mut menu, &mut vars, &mut config, held);
        assert_eq!(config.text_speed, 0x300 + 38);
        menu.cursor[1] = 1;
        keys(&mut menu, &mut vars, &mut config, held);
        assert_eq!(
            config.auto_delay,
            0x300 - 17,
            "the delay slider runs backwards"
        );
    }

    #[test]
    fn dragging_a_volume_follows_the_pointer() {
        let (mut menu, mut vars, mut config) = open();
        menu.page = 2;
        menu.next = 2;
        let mut list = DrawList::with_capacity(256);
        vars.set_work(SW_SCREENCT, 32);
        menu.draw(&vars, &config, &mut list);
        let bar = list.hits().iter().find(|h| h.layer == 11).unwrap().rect;
        let mut grab = MenuInput {
            // 119 of the 474 pixels: a quarter of 128, truncated.
            pointer: Some([SLIDER_START + 119.0, bar.y + 4.0]),
            pointer_held: true,
            click: true,
            ..MenuInput::default()
        };
        menu.update(&mut vars, &mut config, &mut grab, list.hits());
        assert_eq!(config.music_volume, 32);
        let drag = MenuInput {
            pointer: Some([SLIDER_START + SLIDER_LENGTH * 2.0, 0.0]),
            pointer_held: true,
            ..MenuInput::default()
        };
        keys(&mut menu, &mut vars, &mut config, drag);
        assert_eq!(config.music_volume, 128, "the drag goes on off the bar");
    }

    #[test]
    fn display_changes_need_accept() {
        let (mut menu, mut vars, mut config) = open();
        menu.cursor[0] = 4;
        keys(&mut menu, &mut vars, &mut config, pressed(RIGHT));
        assert_eq!((config.resolution, config.resolution_applied), (1, 0));
        keys(&mut menu, &mut vars, &mut config, pressed(ACCEPT));
        assert_eq!(config.resolution_applied, 1);
        keys(&mut menu, &mut vars, &mut config, pressed(RIGHT));
        keys(&mut menu, &mut vars, &mut config, pressed(UP));
        keys(&mut menu, &mut vars, &mut config, MenuInput::default());
        assert_eq!(config.resolution, 1, "undone on leaving the row");
    }

    #[test]
    fn shoulder_buttons_cross_fade_pages_over_32_frames() {
        let (mut menu, mut vars, mut config) = open();
        keys(
            &mut menu,
            &mut vars,
            &mut config,
            pressed(impacto_vm::pad::R1),
        );
        assert_eq!((menu.page, menu.next, menu.slide), (0, 1, 1));
        for _ in 0..31 {
            keys(&mut menu, &mut vars, &mut config, MenuInput::default());
        }
        assert_eq!((menu.page, menu.slide), (1, 0));
        keys(
            &mut menu,
            &mut vars,
            &mut config,
            pressed(impacto_vm::pad::L1),
        );
        assert_eq!(menu.next, 0);
    }

    #[test]
    fn cancel_closes_and_applies_the_voice_volume() {
        let (mut menu, mut vars, mut config) = open();
        config.voice_volume = 100;
        keys(&mut menu, &mut vars, &mut config, pressed(CANCEL));
        assert!(vars.flag(SF_OPTIONSCLOSE));
        assert_eq!(config.voice_volume_applied, 100);
    }

    #[test]
    fn locked_voices_are_greyed_and_ignore_left_and_right() {
        let (mut menu, mut vars, mut config) = open();
        menu.page = 3;
        menu.next = 3;
        menu.cursor[3] = 10;
        menu.shown[3] = 5;
        let held = MenuInput {
            held: LEFT,
            ..MenuInput::default()
        };
        keys(&mut menu, &mut vars, &mut config, held);
        assert_eq!(config.voice_volumes[10], 128);
        menu.cursor[3] = 9;
        menu.shown[3] = 4;
        keys(&mut menu, &mut vars, &mut config, held);
        assert_eq!(config.voice_volumes[9], 127);
    }
}
