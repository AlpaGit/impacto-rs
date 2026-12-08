//! The CG album tab (`Game.exe` init 0x42A650, update 0x42AE40, draw 0x42A7D0) and its viewer
//! (0x42B500 update, 0x42B330 draw).
//!
//! 104 pages in a 4x4 grid that scrolls by rows; a page shows its thumbnail once one of its
//! CG has been seen, with "seen/total" under it. Picking a page opens the viewer on its seen
//! CG, one after the other: the script loads each into a background buffer (`BGload`) on the
//! viewer's request (flags 1341 and 1342). The viewer fits the CG to the screen, zooms from
//! there to 2x and pans; a guide bar can be hidden.

use super::{EXMENU, ExtrasData, GUIDE_Y, SCROLL_SPAN, SCROLL_TOP, SCROLL_TOP_DRAW, THUMB_SRC};
use crate::clearlist::Progress;
use crate::draw::{Alpha, Blend, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::input::{ACCEPT, CANCEL, DOWN, LEFT, MenuInput, RIGHT, UP, X};
use crate::script::ScriptVars;
use crate::text;
use impacto_vm::pad;

const THUMBS: Surface = Surface::ALBUM_THUM;
/// Flags of the viewer's requests: load a CG, it is loaded (set by the script), and three the
/// screen clears when it opens.
const SF_CG_REQUEST: usize = 1341;
const SF_CG_LOADED: usize = 1342;
const SF_CLEARED: [usize; 5] = [1310, super::SF_EXTRAS_CANCEL, 1341, 1342, 1343];
/// The background the script loads (`BGload($W[2307], $W[2306])`), and into which buffer.
const SW_CG_BG: usize = 2306;
const SW_CG_BUFFER: usize = 2307;
/// Surface of background buffer `n`: `$W[3400 + n]`.
const SW_BG_SURFACE: usize = 3400;
const COLUMNS: usize = 4;
const CELLS: usize = 16;
const SCREEN: [f32; 2] = [1920.0, 1080.0];
/// Zoom steps (`Game.exe` 0x549434), the largest zoom (0x5BA560) and the pan step (0x549438).
const ZOOM_STEP: f32 = 0.02;
const ZOOM_MAX: f32 = 2.0;
const PAN_STEP: f32 = 40.0;

/// A page: its thumbnail cell in `album_thum`, its CG as (seen flag, background).
struct Page {
    thumb: u8,
    cgs: &'static [(u16, u16)],
}

const fn page(thumb: u8, cgs: &'static [(u16, u16)]) -> Page {
    Page { thumb, cgs }
}

/// The album's pages (`Game.exe` 0x5C5F18): thumbnail cell, then each CG as its seen flag
/// (a byte of the system data) and the background `BGload` shows. The game's entries have
/// four more words, all zero.
const PAGES: [Page; 104] = [
    page(0, &[(20, 402), (21, 403)]),
    page(1, &[(22, 404), (23, 405), (24, 406)]),
    page(2, &[(29, 411), (30, 413)]),
    page(3, &[(31, 414), (32, 415), (33, 416)]),
    page(4, &[(34, 417), (35, 418)]),
    page(5, &[(36, 419)]),
    page(6, &[(37, 420)]),
    page(7, &[(38, 421), (39, 422), (40, 423)]),
    page(8, &[(41, 424), (42, 425)]),
    page(9, &[(43, 426), (44, 427), (45, 428)]),
    page(10, &[(46, 429), (47, 430)]),
    page(11, &[(48, 431), (49, 432)]),
    page(12, &[(50, 433)]),
    page(13, &[(51, 434), (52, 435)]),
    page(14, &[(53, 436)]),
    page(15, &[(54, 437)]),
    page(16, &[(55, 438)]),
    page(17, &[(56, 439)]),
    page(18, &[(57, 440)]),
    page(19, &[(58, 441), (59, 442)]),
    page(20, &[(60, 443)]),
    page(21, &[(61, 444), (62, 445)]),
    page(22, &[(63, 446), (64, 447)]),
    page(23, &[(65, 448)]),
    page(24, &[(66, 449)]),
    page(25, &[(67, 450), (68, 451), (69, 452)]),
    page(61, &[(154, 542), (155, 543)]),
    page(62, &[(156, 544)]),
    page(63, &[(157, 545)]),
    page(64, &[(158, 546), (159, 547)]),
    page(65, &[(160, 548)]),
    page(26, &[(70, 453), (71, 454), (72, 455)]),
    page(27, &[(73, 456), (74, 457), (75, 458)]),
    page(28, &[(76, 459), (77, 460)]),
    page(29, &[(78, 461), (79, 462), (80, 463)]),
    page(30, &[(81, 464)]),
    page(31, &[(82, 465)]),
    page(32, &[(83, 466), (84, 467), (85, 468)]),
    page(33, &[(86, 469)]),
    page(34, &[(87, 470)]),
    page(35, &[(88, 471), (89, 472), (90, 473)]),
    page(36, &[(91, 474), (92, 475)]),
    page(37, &[(93, 476), (94, 477), (95, 478), (96, 479)]),
    page(38, &[(97, 480), (98, 481)]),
    page(39, &[(99, 482)]),
    page(40, &[(102, 485), (103, 486)]),
    page(41, &[(104, 487), (105, 488)]),
    page(42, &[(106, 489)]),
    page(43, &[(107, 490), (108, 491), (109, 492), (110, 493)]),
    page(66, &[(161, 549), (162, 550)]),
    page(67, &[(163, 551)]),
    page(68, &[(164, 552), (165, 553), (166, 554)]),
    page(69, &[(167, 555)]),
    page(70, &[(168, 556), (169, 557)]),
    page(71, &[(170, 558), (171, 559)]),
    page(72, &[(172, 560)]),
    page(73, &[(173, 561)]),
    page(74, &[(174, 562)]),
    page(75, &[(175, 563)]),
    page(76, &[(176, 564)]),
    page(77, &[(177, 565), (178, 566)]),
    page(78, &[(179, 567)]),
    page(79, &[(180, 568)]),
    page(44, &[(111, 494), (112, 495), (113, 496), (114, 497)]),
    page(45, &[(117, 500), (118, 501)]),
    page(46, &[(119, 502), (120, 503), (122, 505), (121, 504)]),
    page(47, &[(123, 506), (124, 507), (125, 508)]),
    page(48, &[(126, 509), (127, 511), (128, 513), (129, 515)]),
    page(49, &[(131, 517), (132, 518)]),
    page(50, &[(133, 519), (134, 520)]),
    page(51, &[(135, 521)]),
    page(52, &[(136, 522), (137, 523), (138, 524)]),
    page(53, &[(139, 525), (140, 526), (141, 527)]),
    page(54, &[(142, 528)]),
    page(55, &[(143, 529), (144, 530)]),
    page(57, &[(146, 532)]),
    page(56, &[(145, 531)]),
    page(58, &[(147, 533), (148, 534), (149, 535)]),
    page(59, &[(150, 536), (152, 540)]),
    page(60, &[(153, 541)]),
    page(80, &[(181, 569), (182, 571)]),
    page(106, &[(186, 575)]),
    page(107, &[(187, 576)]),
    page(81, &[(183, 572), (184, 573)]),
    page(82, &[(1, 369)]),
    page(83, &[(2, 370)]),
    page(84, &[(3, 371)]),
    page(85, &[(4, 372)]),
    page(86, &[(5, 373)]),
    page(87, &[(6, 374)]),
    page(88, &[(7, 375)]),
    page(89, &[(8, 376)]),
    page(91, &[(10, 378)]),
    page(92, &[(11, 379)]),
    page(93, &[(12, 380)]),
    page(95, &[(14, 382)]),
    page(96, &[(15, 383)]),
    page(98, &[(17, 389)]),
    page(99, &[(18, 390)]),
    page(100, &[(19, 391)]),
    page(102, &[(188, 384)]),
    page(103, &[(189, 385)]),
    page(104, &[(190, 386)]),
    page(105, &[(191, 387)]),
];

/// Rows of four pages (`Game.exe` 0x42A4F0).
const ROWS: usize = PAGES.len().div_ceil(COLUMNS);

/// The CG seen and their total over all pages (`Game.exe` 0x42A410), for the clear list.
pub fn seen_progress(data: &impl ExtrasData) -> Progress {
    let cgs = || PAGES.iter().flat_map(|p| p.cgs);
    Progress {
        done: cgs().filter(|&&(flag, _)| data.cg_seen(flag)).count() as u32,
        total: cgs().count() as u32,
    }
}

/// One of the viewer's two layers: the CG shown and the next one fading in over it.
#[derive(Debug, Clone, Copy, Default)]
struct Layer {
    /// Background buffer 0 or 1 (`Game.exe` 0xDE8FD8): `BGload` numbers it from 1, its
    /// surface is `$W[3400 + buffer]`.
    buffer: usize,
    zoom: f32,
    /// The zoom that fits the CG to the screen, at most 1.
    fit: f32,
    size: [f32; 2],
    /// The CG point at the centre of the screen.
    center: [f32; 2],
    /// Opacity, 0 to 16.
    fade: i32,
}

impl Layer {
    /// The CG span shown on `axis`, kept inside the CG, when it is larger than the screen.
    fn span(&self, axis: usize) -> Option<(f32, f32)> {
        let visible = SCREEN[axis] / self.zoom;
        let size = self.size[axis];
        if size <= visible {
            return None;
        }
        let half = visible * 0.5;
        let (mut lo, mut hi) = (self.center[axis] - half, self.center[axis] + half);
        if lo < 0.0 {
            hi -= lo;
            lo = 0.0;
        }
        if size < hi {
            lo -= hi - size;
            hi = size;
        }
        Some((lo, hi))
    }

    /// `Game.exe` 0x42BAE0: keeps the view inside the CG; a CG narrower than the screen
    /// stays centred.
    fn clamp(&mut self) {
        for axis in 0..2 {
            self.center[axis] = match self.span(axis) {
                Some((lo, hi)) => (hi - lo) * 0.5 + lo,
                None => self.size[axis] * 0.5,
            };
        }
    }

    /// `Game.exe` 0x42BC70: the part of the CG shown and where it lands on screen.
    fn rects(&self) -> (Rect, Rect) {
        let mut src = [0.0; 4];
        let mut dst = [0.0; 4];
        for axis in 0..2 {
            match self.span(axis) {
                Some((lo, hi)) => {
                    src[axis] = lo;
                    src[axis + 2] = hi - lo;
                    dst[axis + 2] = SCREEN[axis];
                }
                None => {
                    let margin = (SCREEN[axis] - self.size[axis] * self.zoom) * 0.5;
                    src[axis + 2] = self.size[axis];
                    dst[axis] = margin;
                    dst[axis + 2] = SCREEN[axis] - margin;
                }
            }
        }
        (
            Rect::new(src[0], src[1], src[2], src[3]),
            Rect::new(dst[0], dst[1], dst[2] - dst[0], dst[3] - dst[1]),
        )
    }
}

/// Where the viewer stands (`Game.exe` 0xDE8F44).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Viewer {
    Closed,
    /// 16 frames before it starts to show.
    Opening,
    Open,
    /// Fading out, then 16 frames before the grid answers again.
    Closing,
}

/// The album tab's state.
#[derive(Debug)]
pub struct Album {
    /// Top row of the grid (`Game.exe` 0xDE7A9C); kept between openings.
    row: usize,
    /// Cell under the cursor, 0 to 15 (0xDE65F4).
    cursor: usize,
    /// Seen CG of each page, as indices into its list (0xDE65F8), and their count (0xDE63E0).
    seen: [[u8; 10]; PAGES.len()],
    seen_count: [u8; PAGES.len()],
    dragging: bool,
    viewer: Viewer,
    /// Frames of the opening and closing waits (0xDE8F48).
    wait: i32,
    /// The viewer's opacity, 0 to 16 (0xDE8F5C).
    fade: i32,
    /// The CG shown, and how many the page has seen (0xDE8F54, 0xDE8F58).
    index: usize,
    count: usize,
    layers: [Layer; 2],
    /// Frames the zoom stays at 1x once it got there (0xDE8FE8).
    hold: u8,
    /// The guide bar shows (0xDE8FE4).
    guide: bool,
    /// The pointer's last position (0x5C6E68), in whole pixels as the game reads it.
    last_pointer: Option<[f32; 2]>,
}

impl Default for Album {
    fn default() -> Self {
        Self {
            row: 0,
            cursor: 0,
            seen: [[0; 10]; PAGES.len()],
            seen_count: [0; PAGES.len()],
            dragging: false,
            viewer: Viewer::Closed,
            wait: 0,
            fade: 0,
            index: 0,
            count: 0,
            layers: [Layer::default(); 2],
            hold: 0,
            // Set once at start (`Game.exe` 0x42A4F0); the viewer keeps it between openings.
            guide: true,
            last_pointer: None,
        }
    }
}

impl Album {
    /// `Game.exe` 0x42A650.
    pub(super) fn init(&mut self, vars: &mut impl ScriptVars, data: &impl ExtrasData) {
        for flag in SF_CLEARED {
            vars.set_flag(flag, false);
        }
        vars.set_work(SW_CG_BG, 0);
        vars.set_work(SW_CG_BUFFER, 0);
        self.layers = [
            Layer {
                buffer: 0,
                ..Layer::default()
            },
            Layer {
                buffer: 1,
                ..Layer::default()
            },
        ];
        self.fade = 0;
        self.cursor = 0;
        self.viewer = Viewer::Closed;
        self.wait = 0;
        for (p, page) in PAGES.iter().enumerate() {
            let mut n = 0;
            for (i, &(flag, _)) in page.cgs.iter().enumerate() {
                if data.cg_seen(flag) {
                    // INVARIANT: a page has at most 10 CG.
                    self.seen[p][n] = i as u8;
                    n += 1;
                }
            }
            // INVARIANT: at most 10.
            self.seen_count[p] = n as u8;
        }
    }

    /// The viewer is open or fading: the tabs do not answer.
    pub(super) fn viewing(&self) -> bool {
        self.viewer != Viewer::Closed || self.fade != 0
    }

    /// The viewer has faded in fully: the grid and the tabs are not drawn.
    pub(super) fn covers_grid(&self) -> bool {
        self.fade >= 16
    }

    /// `Game.exe` 0x42BBE0: asks the script to load the CG shown into the free buffer.
    fn request(&self, vars: &mut impl ScriptVars) {
        let page = self.cursor + self.row * COLUMNS;
        let cg = PAGES[page].cgs[usize::from(self.seen[page][self.index])];
        vars.set_work(SW_CG_BG, i32::from(cg.1));
        // INVARIANT: buffers are 0 or 1.
        vars.set_work(SW_CG_BUFFER, self.layers[1].buffer as i32 + 1);
        vars.set_flag(SF_CG_REQUEST, true);
        vars.set_flag(SF_CG_LOADED, false);
    }

    /// `Game.exe` 0x42AE40.
    pub(super) fn update(
        &mut self,
        vars: &mut impl ScriptVars,
        data: &impl ExtrasData,
        input: &MenuInput,
        hits: &[HitRect],
    ) {
        if self.viewer == Viewer::Open || self.fade != 0 {
            self.update_viewer(vars, data, input, hits);
            return;
        }
        match self.viewer {
            Viewer::Opening => {
                self.wait += 1;
                if self.wait == 16 {
                    self.viewer = Viewer::Open;
                }
                return;
            }
            Viewer::Closing => {
                self.wait -= 1;
                if self.wait == 0 {
                    self.viewer = Viewer::Closed;
                }
                return;
            }
            _ => {}
        }
        let mut accept = false;
        if input.pointer_held && (self.dragging || input.over(hits, 2, 2)) {
            self.dragging = true;
            let y = input.pointer.map_or(0.0, |p| p[1]) as i32;
            self.row =
                (ROWS - 4) * (y - SCROLL_TOP).clamp(0, SCROLL_SPAN) as usize / SCROLL_SPAN as usize;
        } else {
            if !input.pointer_held {
                self.dragging = false;
            }
            let cell = || (0..CELLS).find(|&i| input.over(hits, 3, i as u16));
            if input.click {
                if let Some(i) = cell() {
                    self.cursor = i;
                    accept = true;
                }
            } else if input.wheel < 0 {
                if input.over(hits, 2, 0) && self.row < ROWS - 4 {
                    self.row += 1;
                }
            } else if input.wheel == 0 {
                if let Some(i) = cell() {
                    self.cursor = i;
                }
            } else if input.over(hits, 2, 0) && self.row != 0 {
                self.row -= 1;
            }
        }
        if !accept {
            if input.pressed & CANCEL != 0 || input.right_click {
                vars.set_flag(super::SF_EXTRAS_CANCEL, true);
                return;
            }
            if input.pressed & ACCEPT != 0 {
                accept = true;
            } else if input.repeated & UP != 0 {
                if self.cursor < COLUMNS {
                    self.row = self.row.saturating_sub(1);
                } else {
                    self.cursor -= COLUMNS;
                }
            } else if input.repeated & DOWN != 0 {
                if self.cursor < CELLS - COLUMNS {
                    self.cursor += COLUMNS;
                } else if self.row < ROWS - 4 {
                    self.row += 1;
                }
            } else if input.repeated & LEFT != 0 {
                if self.cursor % COLUMNS == 0 {
                    self.cursor += 3;
                } else {
                    self.cursor -= 1;
                }
            } else if input.repeated & RIGHT != 0 {
                if self.cursor % COLUMNS == 3 {
                    self.cursor -= 3;
                } else {
                    self.cursor += 1;
                }
            }
        }
        let page = self.cursor + self.row * COLUMNS;
        let seen = self.seen_count.get(page).copied().unwrap_or(0);
        if !accept || seen == 0 {
            return;
        }
        self.guide = true;
        self.layers[0].size = [0.0; 2];
        self.layers[1].size = [0.0; 2];
        self.fade = 0;
        self.count = usize::from(seen);
        self.layers[0].fade = 0;
        self.layers[1].fade = 0;
        self.index = 0;
        self.viewer = Viewer::Opening;
        self.wait = 0;
        self.request(vars);
        self.hold = 0;
    }

    /// `Game.exe` 0x42B500.
    fn update_viewer(
        &mut self,
        vars: &mut impl ScriptVars,
        data: &impl ExtrasData,
        input: &MenuInput,
        hits: &[HitRect],
    ) {
        self.hold = self.hold.saturating_sub(1);
        if vars.flag(SF_CG_REQUEST) {
            if !vars.flag(SF_CG_LOADED) {
                return;
            }
            let surface = vars.work(SW_BG_SURFACE + self.layers[1].buffer);
            // The script loaded it; wait until the renderer knows its size (the game reads
            // the texture at once).
            let Some(size) = u16::try_from(surface)
                .ok()
                .and_then(|s| data.texture_size(Surface(s)))
            else {
                return;
            };
            vars.set_flag(SF_CG_REQUEST, false);
            vars.set_flag(SF_CG_LOADED, false);
            // `Game.exe` 0x42B260: fit the CG, centred.
            let fit = if SCREEN[0] < size[0] {
                SCREEN[0] / size[0]
            } else if SCREEN[1] < size[1] {
                SCREEN[1] / size[1]
            } else {
                1.0
            };
            let next = &mut self.layers[1];
            next.size = size;
            next.fit = fit;
            next.zoom = fit;
            next.center = [size[0] * 0.5, size[1] * 0.5];
            next.fade = 1;
        }
        if self.viewer == Viewer::Closing {
            if self.fade != 0 {
                self.layers[0].fade -= 1;
                self.fade -= 1;
            }
            return;
        }
        if self.fade < 16 {
            self.layers[1].fade += 1;
            if self.layers[1].fade == 16 {
                self.fade = 16;
                self.swap();
            } else {
                self.fade += 1;
            }
            return;
        }
        if self.layers[1].fade != 0 {
            self.layers[1].fade += 1;
            if self.layers[1].fade == 16 {
                self.swap();
            }
            return;
        }
        self.navigate(vars, input, hits);
    }

    /// `Game.exe` 0x42BDF0: the CG faded in becomes the one shown.
    fn swap(&mut self) {
        let shown = self.layers[0].buffer;
        self.layers[0] = self.layers[1];
        self.layers[1] = Layer {
            buffer: shown,
            ..Layer::default()
        };
    }

    /// The viewer's input once a CG shows (`Game.exe` 0x42B6A0 on).
    fn navigate(&mut self, vars: &mut impl ScriptVars, input: &MenuInput, hits: &[HitRect]) {
        // The game divides window pixels by the window's scale; the pointer is in screen
        // pixels here, so the scale is 1.
        let pointer = input.pointer.map(|p| [p[0].trunc(), p[1].trunc()]);
        let delta = match (pointer, self.last_pointer) {
            (Some(p), Some(l)) => [p[0] - l[0], p[1] - l[1]],
            _ => [0.0; 2],
        };
        if pointer.is_some() {
            self.last_pointer = pointer;
        }
        if input.pointer_held {
            let shown = &mut self.layers[0];
            shown.center[0] -= delta[0];
            shown.center[1] -= delta[1];
            shown.clamp();
        } else if input.click {
            if input.over(hits, 4, 0) {
                self.guide = false;
            } else if input.over(hits, 4, 1) {
                self.guide = true;
            } else {
                self.next(vars);
                return;
            }
        } else if input.middle_click {
            self.layers[0].zoom = 1.0;
            self.hold = 20;
            self.layers[0].clamp();
            return;
        }
        if input.pressed & X != 0 {
            self.guide = !self.guide;
            return;
        }
        if input.pressed & ACCEPT != 0 {
            self.next(vars);
            return;
        }
        if input.pressed & CANCEL != 0 || input.right_click {
            self.viewer = Viewer::Closing;
            return;
        }
        // The game's wheel counts 120 per notch, and 60 per zoom step.
        let steps = |wheel: i32| (wheel.unsigned_abs() * 2).max(1) as f32;
        let zoom = if self.hold != 0 {
            0.0
        } else if input.held & (pad::R1 | pad::R2) != 0 {
            1.0
        } else if input.held & (pad::L1 | pad::L2) != 0 {
            -1.0
        } else if input.wheel < 0 {
            steps(input.wheel)
        } else if input.wheel > 0 {
            -steps(input.wheel)
        } else {
            0.0
        };
        let shown = &mut self.layers[0];
        if zoom > 0.0 {
            if ZOOM_MAX <= shown.zoom {
                return;
            }
            if shown.zoom < 1.0 && 1.0 <= zoom * ZOOM_STEP + shown.zoom {
                shown.zoom = 1.0;
                self.hold = 20;
            } else {
                shown.zoom = (shown.zoom + zoom * ZOOM_STEP).min(ZOOM_MAX);
            }
            shown.clamp();
        } else if zoom < 0.0 {
            if shown.zoom <= shown.fit {
                return;
            }
            if 1.0 < shown.zoom && shown.zoom + zoom * ZOOM_STEP <= 1.0 {
                shown.zoom = 1.0;
                self.hold = 20;
            } else {
                shown.zoom = (shown.zoom + zoom * ZOOM_STEP).max(shown.fit);
            }
            shown.clamp();
        } else {
            // The pad pans by 40 while no zoom key is held (`Game.exe` 0x42B9FC).
            for (bit, axis, step) in [
                (pad::UP, 1, -PAN_STEP),
                (pad::DOWN, 1, PAN_STEP),
                (pad::LEFT, 0, -PAN_STEP),
                (pad::RIGHT, 0, PAN_STEP),
            ] {
                if input.held & bit != 0 {
                    shown.center[axis] += step;
                    shown.clamp();
                }
            }
        }
    }

    /// The page's next seen CG, or closing after the last (`Game.exe` 0x42B7E5).
    fn next(&mut self, vars: &mut impl ScriptVars) {
        if self.index + 1 == self.count {
            self.viewer = Viewer::Closing;
        } else {
            self.index += 1;
            self.request(vars);
        }
    }

    /// `Game.exe` 0x42A7D0: the grid with the top row `row`, at opacity `a`.
    pub(super) fn draw(&self, a: Alpha, out: &mut DrawList) {
        if a == 0 {
            return;
        }
        let first = self.row * COLUMNS;
        let thumb_y = if ROWS < 5 {
            SCROLL_TOP_DRAW
        } else {
            (self.row * 696 / (ROWS - 4)) as f32 + SCROLL_TOP_DRAW
        };
        out.sprite(EXMENU, THUMB_SRC, 1818.0, thumb_y, a);
        out.hit(2, 2, Rect::new(1818.0, thumb_y, 42.0, 78.0));
        let frame = |sy| Rect::new(2766.0, sy, 306.0, 180.0);
        for cell in 0..CELLS {
            let (x, y) = cell_at(cell);
            let page = first + cell;
            if let Some(p) = PAGES.get(page) {
                if self.seen_count[page] == 0 {
                    out.sprite(EXMENU, frame(690.0), x - 6.0, y - 6.0, a);
                } else {
                    let t = f32::from(p.thumb);
                    let src =
                        Rect::new((t % 10.0) * 294.0, (t / 10.0).floor() * 168.0, 288.0, 162.0);
                    out.sprite(THUMBS, src, x, y, a);
                }
                out.sprite(EXMENU, frame(354.0), x - 6.0, y - 6.0, a);
            } else {
                out.sprite(EXMENU, frame(168.0), x - 6.0, y - 6.0, a);
            }
            if cell == self.cursor {
                out.push(DrawCmd::Sprite {
                    surface: EXMENU,
                    src: Rect::new(2766.0, 0.0, 288.0, 162.0),
                    dst: Rect::new(x, y, 288.0, 162.0),
                    color: 0xFF_FFFF,
                    alpha: a,
                    blend: Blend::Add,
                });
            }
        }
        // "seen/total" right-aligned under each page, in the 1280x720 space. The game
        // measures it at size 20 and draws it at 24.
        for cell in 0..CELLS {
            let page = first + cell;
            let Some(p) = PAGES.get(page) else { continue };
            let seen = self.seen_count[page];
            if seen == 0 {
                continue;
            }
            let mut buf = [0u8; 8];
            let label = fraction(seen, p.cgs.len(), &mut buf);
            let (c, r) = ((cell % COLUMNS) as i32, (cell / COLUMNS) as i32);
            let x = (1584 + 648 * c) / 3 - text::ascii_width(label, 256, 20);
            let y = (660 + 372 * r) / 3;
            text::draw_ascii(out, label, [x + 1, y + 1], 24, 0, a);
            text::draw_ascii(out, label, [x, y], 24, 0xFF_FFFF, a);
        }
        out.sprite(
            EXMENU,
            Rect::new(0.0, 2172.0, 1920.0, 78.0),
            0.0,
            GUIDE_Y,
            a,
        );
        out.hit(2, 0, Rect::new(474.0, 180.0, 1386.0, 768.0));
        out.hit(2, 1, Rect::new(1824.0, 180.0, 36.0, 768.0));
        for cell in 0..CELLS {
            let (x, y) = cell_at(cell);
            // INVARIANT: CELLS is 16.
            out.hit(3, cell as u16, Rect::new(x, y, 288.0, 160.0));
        }
    }

    /// The viewer over the grid (`Game.exe` 0x42BF10's second half and 0x42B330).
    pub(super) fn draw_viewer(&self, vars: &impl ScriptVars, out: &mut DrawList) {
        if self.viewer != Viewer::Open && self.fade == 0 {
            return;
        }
        for layer in &self.layers {
            if layer.fade == 0 {
                continue;
            }
            let a = layer.fade << 4;
            let surface = vars.work(SW_BG_SURFACE + layer.buffer);
            let Ok(surface) = u16::try_from(surface) else {
                continue;
            };
            let (src, dst) = layer.rects();
            out.stretched(Surface(surface), src, dst, 0xFF_FFFF, a);
            // Black over the screen the CG leaves uncovered.
            let black = |out: &mut DrawList, r| {
                out.push(DrawCmd::Fill {
                    dst: r,
                    color: 0,
                    alpha: a,
                })
            };
            if dst.x > 0.0 {
                black(out, Rect::new(0.0, 0.0, dst.x, SCREEN[1]));
            }
            let right = dst.x + dst.w;
            if right < SCREEN[0] {
                black(out, Rect::new(right, 0.0, SCREEN[0] - right, SCREEN[1]));
            }
            if dst.y > 0.0 {
                black(out, Rect::new(0.0, 0.0, SCREEN[0], dst.y));
            }
            let bottom = dst.y + dst.h;
            if bottom > 0.0 {
                black(out, Rect::new(0.0, bottom, SCREEN[0], SCREEN[1] - bottom));
            }
        }
        if self.fade > 0 {
            if self.guide {
                let src = Rect::new(0.0, 2250.0, 1920.0, 78.0);
                out.sprite(EXMENU, src, 0.0, GUIDE_Y, self.fade << 4);
                out.hit(4, 0, Rect::new(754.0, 973.0, 1126.0, 60.0));
                crate::input::footer_back(out, 1656.0);
            } else {
                out.hit(4, 1, Rect::new(0.0, 972.0, 1920.0, 108.0));
            }
        }
    }
}

/// Top left of grid cell `cell`.
fn cell_at(cell: usize) -> (f32, f32) {
    let (c, r) = (cell % COLUMNS, cell / COLUMNS);
    ((516 + 324 * c) as f32, (210 + 186 * r) as f32)
}

/// "seen/total" in ASCII.
fn fraction(seen: u8, total: usize, buf: &mut [u8; 8]) -> &[u8] {
    let mut len = 0;
    for (i, n) in [usize::from(seen), total].into_iter().enumerate() {
        if i == 1 {
            buf[len] = b'/';
            len += 1;
        }
        // INVARIANT: at most 10 CG a page, two digits.
        if n >= 10 {
            buf[len] = b'0' + (n / 10) as u8;
            len += 1;
        }
        buf[len] = b'0' + (n % 10) as u8;
        len += 1;
    }
    &buf[..len]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;

    struct Seen(Vec<u16>);

    impl ExtrasData for Seen {
        fn cg_seen(&self, flag: u16) -> bool {
            self.0.contains(&flag)
        }
        fn track_heard(&self, _: u8) -> bool {
            false
        }
        fn texture_size(&self, _: Surface) -> Option<[f32; 2]> {
            Some([2560.0, 1440.0])
        }
    }

    fn opened(seen: &[u16]) -> (Album, Vars, Seen) {
        let data = Seen(seen.to_vec());
        let mut vars = Vars::new();
        let mut album = Album::default();
        album.init(&mut vars, &data);
        (album, vars, data)
    }

    #[test]
    fn pages_count_their_seen_cg() {
        let (album, _, data) = opened(&[21, 22, 24]);
        assert_eq!(album.seen_count[..3], [1, 2, 0]);
        assert_eq!(album.seen[1][..2], [0, 2]);
        let progress = seen_progress(&data);
        assert_eq!(progress.done, 3);
        assert_eq!(
            progress.total,
            PAGES.iter().map(|p| p.cgs.len() as u32).sum()
        );
    }

    #[test]
    fn picking_a_page_asks_the_script_for_its_first_seen_cg() {
        let (mut album, mut vars, data) = opened(&[23]);
        album.cursor = 1;
        let input = MenuInput {
            pressed: ACCEPT,
            ..MenuInput::default()
        };
        album.update(&mut vars, &data, &input, &[]);
        assert_eq!(album.viewer, Viewer::Opening);
        assert_eq!(vars.work(SW_CG_BG), 405);
        assert_eq!(vars.work(SW_CG_BUFFER), 2);
        assert!(vars.flag(SF_CG_REQUEST));
    }

    #[test]
    fn a_page_without_seen_cg_does_not_open() {
        let (mut album, mut vars, data) = opened(&[]);
        let input = MenuInput {
            pressed: ACCEPT,
            ..MenuInput::default()
        };
        album.update(&mut vars, &data, &input, &[]);
        assert_eq!(album.viewer, Viewer::Closed);
    }

    #[test]
    fn a_large_cg_fits_the_screen_and_zooms_to_one_with_a_hold() {
        let mut layer = Layer {
            size: [2560.0, 1440.0],
            zoom: 0.75,
            fit: 0.75,
            center: [1280.0, 720.0],
            ..Layer::default()
        };
        let (src, dst) = layer.rects();
        assert_eq!(src, Rect::new(0.0, 0.0, 2560.0, 1440.0));
        assert_eq!(dst, Rect::new(0.0, 0.0, 1920.0, 1080.0));
        layer.zoom = 1.0;
        layer.center = [0.0, 0.0];
        layer.clamp();
        assert_eq!(layer.center, [960.0, 540.0], "kept inside the CG");
    }

    #[test]
    fn the_viewer_fades_the_cg_in_once_loaded() {
        let (mut album, mut vars, data) = opened(&[20]);
        let accept = MenuInput {
            pressed: ACCEPT,
            ..MenuInput::default()
        };
        album.update(&mut vars, &data, &accept, &[]);
        let idle = MenuInput::default();
        for _ in 0..16 {
            album.update(&mut vars, &data, &idle, &[]);
        }
        assert_eq!(album.viewer, Viewer::Open);
        album.update(&mut vars, &data, &idle, &[]);
        assert_eq!(album.fade, 0, "waits for the script");
        vars.set_flag(SF_CG_LOADED, true);
        vars.set_work(SW_BG_SURFACE + 1, 300);
        for _ in 0..15 {
            album.update(&mut vars, &data, &idle, &[]);
        }
        assert_eq!(album.fade, 16);
        assert_eq!(album.layers[0].fit, 0.75);
        assert_eq!(album.layers[0].fade, 16);
    }
}
