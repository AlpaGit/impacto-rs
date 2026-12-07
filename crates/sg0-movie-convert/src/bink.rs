//! The game's Bink 2 decoder, `bink2w32.dll`, loaded from the user's game folder: 32-bit
//! only, so the converter must be built for `i686-pc-windows-msvc`. Never copied anywhere.
//!
//! Calls as `Game.exe` makes them (0x4B2840 opens, 0x4B23F0 decodes): `BinkOpen` with
//! `BINKSNDTRACK | BINKALPHA`, `BinkDoFrame`, `BinkCopyToBuffer` to a 32-bit BGRA surface
//! (type 5), `BinkNextFrame`, `BinkClose`. Unlike the game, no sound system is set and no
//! sound track opened (`BinkSetSoundTrack(0, NULL)`): the decoder must stay silent; the
//! sound is taken from the file by FFmpeg.

use std::ffi::{CStr, CString, c_char, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

type Module = *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> Module;
    fn GetProcAddress(module: Module, name: *const c_char) -> *mut c_void;
    fn FreeLibrary(module: Module) -> i32;
    fn GetLastError() -> u32;
}

/// Resolves the DLL's own imports from its folder (the French patch's proxy forwards to a
/// DLL beside it).
const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x8;

/// `BinkOpen` flags `Game.exe` passes (0x4B28F6: 0x104000).
const BINKSNDTRACK: u32 = 0x4000;
const BINKALPHA: u32 = 0x10_0000;
/// `BinkCopyToBuffer` surface: 32 bits per pixel, bytes B, G, R, A (the game's type 5), and
/// the whole frame rather than the changed rectangles.
const BINKSURFACE32BGRA: u32 = 5;
const BINKCOPYALL: u32 = 0x8000_0000;

/// The leading fields of Bink's `BINK` structure, at the offsets `Game.exe` reads them.
#[repr(C)]
struct BinkHead {
    width: u32,
    height: u32,
    frames: u32,
    frame_num: u32,
    last_frame_num: u32,
    frame_rate: u32,
    frame_rate_div: u32,
    read_error: u32,
    reserved: u32,
    /// The open flags as Bink kept them: bit 20 says the file has alpha (0x4B2950 reads it
    /// at +0x24 to choose the blending).
    open_flags: u32,
}

type OpenFn = unsafe extern "system" fn(*const c_char, u32) -> *mut BinkHead;
type DoFrameFn = unsafe extern "system" fn(*mut BinkHead) -> i32;
type NextFrameFn = unsafe extern "system" fn(*mut BinkHead);
type CopyFn = unsafe extern "system" fn(*mut BinkHead, *mut c_void, i32, u32, u32, u32, u32) -> i32;
type CloseFn = unsafe extern "system" fn(*mut BinkHead);
type SoundTrackFn = unsafe extern "system" fn(u32, *const u32);
type ErrorFn = unsafe extern "system" fn() -> *const c_char;

/// The loaded DLL and the functions the converter calls.
pub struct Bink {
    module: Module,
    open: OpenFn,
    do_frame: DoFrameFn,
    next_frame: NextFrameFn,
    copy: CopyFn,
    close: CloseFn,
    sound_track: SoundTrackFn,
    error: ErrorFn,
}

/// Exported names are stdcall-decorated: `_Name@<argument bytes>`.
fn symbol(module: Module, name: &CStr) -> Result<*mut c_void> {
    // SAFETY: `module` is a loaded module handle and `name` a NUL-terminated string.
    let f = unsafe { GetProcAddress(module, name.as_ptr()) };
    ensure!(!f.is_null(), "the Bink DLL has no {name:?}");
    Ok(f)
}

impl Bink {
    /// Loads the decoder from the game folder: the original DLL the French patch renames
    /// (`bink2w32_sg0fr.dll`) first, else `bink2w32.dll`.
    pub fn load(game: &Path) -> Result<Self> {
        if !cfg!(target_arch = "x86") {
            bail!(
                "the game's Bink DLL is 32-bit: build with ./x.sh build --release \
                 --target i686-pc-windows-msvc -p sg0-movie-convert"
            );
        }
        let path = ["bink2w32_sg0fr.dll", "bink2w32.dll"]
            .iter()
            .map(|name| game.join(name))
            .find(|path| path.is_file())
            .with_context(|| format!("no bink2w32.dll in {}", game.display()))?;
        // A wide, NUL-terminated copy of the path for the Win32 call.
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call.
        let module = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_WITH_ALTERED_SEARCH_PATH,
            )
        };
        if module.is_null() {
            // SAFETY: no precondition.
            let code = unsafe { GetLastError() };
            bail!("cannot load {} (Windows error {code})", path.display());
        }
        free_on_error(module, || {
            // SAFETY (all transmutes): each symbol is the stdcall function of that name in
            // Bink 2's API (bink.h), whose decorated name gives the size of its arguments.
            unsafe {
                Ok(Self {
                    module,
                    open: std::mem::transmute::<*mut c_void, OpenFn>(symbol(
                        module,
                        c"_BinkOpen@8",
                    )?),
                    do_frame: std::mem::transmute::<*mut c_void, DoFrameFn>(symbol(
                        module,
                        c"_BinkDoFrame@4",
                    )?),
                    next_frame: std::mem::transmute::<*mut c_void, NextFrameFn>(symbol(
                        module,
                        c"_BinkNextFrame@4",
                    )?),
                    copy: std::mem::transmute::<*mut c_void, CopyFn>(symbol(
                        module,
                        c"_BinkCopyToBuffer@28",
                    )?),
                    close: std::mem::transmute::<*mut c_void, CloseFn>(symbol(
                        module,
                        c"_BinkClose@4",
                    )?),
                    sound_track: std::mem::transmute::<*mut c_void, SoundTrackFn>(symbol(
                        module,
                        c"_BinkSetSoundTrack@8",
                    )?),
                    error: std::mem::transmute::<*mut c_void, ErrorFn>(symbol(
                        module,
                        c"_BinkGetError@0",
                    )?),
                })
            }
        })
    }

    /// Opens a movie, without sound.
    pub fn open(&self, path: &Path) -> Result<Movie<'_>> {
        let name = path
            .to_str()
            .and_then(|s| CString::new(s).ok())
            .with_context(|| format!("{} is not a valid path for Bink", path.display()))?;
        // SAFETY: `name` is NUL-terminated; a track count of 0 needs no track array.
        let head = unsafe {
            (self.sound_track)(0, std::ptr::null());
            (self.open)(name.as_ptr(), BINKSNDTRACK | BINKALPHA)
        };
        if head.is_null() {
            // SAFETY: Bink returns a NUL-terminated message, or null.
            let message = unsafe {
                let e = (self.error)();
                if e.is_null() {
                    ""
                } else {
                    CStr::from_ptr(e).to_str().unwrap_or("")
                }
            };
            bail!("Bink cannot open {}: {message}", path.display());
        }
        Ok(Movie { bink: self, head })
    }
}

/// Frees `module` if building the API fails.
fn free_on_error(module: Module, build: impl FnOnce() -> Result<Bink>) -> Result<Bink> {
    let bink = build();
    if bink.is_err() {
        // SAFETY: the module was loaded above and nothing of it is used afterwards.
        unsafe { FreeLibrary(module) };
    }
    bink
}

impl Drop for Bink {
    fn drop(&mut self) {
        // SAFETY: every `Movie` borrows `self`, so all are closed by now.
        unsafe { FreeLibrary(self.module) };
    }
}

/// An open movie.
pub struct Movie<'a> {
    bink: &'a Bink,
    head: *mut BinkHead,
}

impl Movie<'_> {
    fn head(&self) -> &BinkHead {
        // SAFETY: `head` is the live BINK returned by BinkOpen, closed only in `drop`.
        unsafe { &*self.head }
    }

    pub fn width(&self) -> u32 {
        self.head().width
    }

    pub fn height(&self) -> u32 {
        self.head().height
    }

    pub fn frames(&self) -> u32 {
        self.head().frames
    }

    pub fn rate(&self) -> (u32, u32) {
        (self.head().frame_rate, self.head().frame_rate_div)
    }

    pub fn alpha(&self) -> bool {
        self.head().open_flags & BINKALPHA != 0
    }

    /// Decodes the current frame into `bgra` (`width * height * 4` bytes, rows from the
    /// top), then moves to the next frame.
    pub fn decode_next(&mut self, bgra: &mut [u8]) -> Result<()> {
        let (width, height) = (self.width(), self.height());
        let pitch = width.checked_mul(4).context("frame too wide")?;
        ensure!(
            bgra.len() as u64 == u64::from(pitch) * u64::from(height),
            "frame buffer of {} bytes for {width}x{height}",
            bgra.len()
        );
        let pitch = i32::try_from(pitch).context("frame too wide")?;
        // SAFETY: `head` is live and `bgra` holds exactly `height` rows of `pitch` bytes.
        unsafe {
            (self.bink.do_frame)(self.head);
            (self.bink.copy)(
                self.head,
                bgra.as_mut_ptr().cast(),
                pitch,
                height,
                0,
                0,
                BINKSURFACE32BGRA | BINKCOPYALL,
            );
            (self.bink.next_frame)(self.head);
        }
        Ok(())
    }
}

impl Drop for Movie<'_> {
    fn drop(&mut self) {
        // SAFETY: `head` came from BinkOpen and is closed once.
        unsafe { (self.bink.close)(self.head) };
    }
}
