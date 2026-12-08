//! Indices of the script work memory (`ScrWork`, `$W`) and of the flags (`$F`) that the
//! engine itself reads or writes, as named by impacto (`profiles/common/scriptvars.lua`).
//! STEINS;GATE 0 shares this layout with Chaos;Child.

/// Size of the script work memory, in 32-bit words.
pub const GLOBALS: usize = 8000;
/// Number of flags.
pub const FLAGS: usize = 8000;

pub const SW_MESWINDOW0ALPHA: usize = 2105;
pub const SW_TITLEMODE: usize = 2115;
pub const SW_TITLEMOVIECT: usize = 2116;
pub const SW_TITLEDISPCT: usize = 2119;
/// The title menu item picked (`SW_TITLECUR1` of Chaos;Child).
pub const SW_TITLECUR: usize = 2139;
pub const SW_SYSSEL: usize = 2128;
pub const SW_LINEID: usize = 2345;
pub const SW_SCRIPTID: usize = 2346;
/// The answer of the save system's storage requests: 1 while busy, then 0 or an error.
pub const SW_SAVEERRORCODE: usize = 3333;
/// Flags `Save(40)`, `Save(45)` and `Save(46)` raise (`Game.exe` 0x48150C, 0x4815A6,
/// 0x4815B9); our names.
pub const SF_SAVE40: usize = 1370;
pub const SF_SAVE45: usize = 1371;
pub const SF_SAVE46: usize = 1372;

/// Save system words and flags of SG0 (`Game.exe` 0x479920 to 0x47A730, 0x485BC0), our
/// names. The chapter a save is named after; 0xFFFF while no save is possible.
pub const SW_CHAPTER: usize = 4300;
/// Seconds played in this save, shown by the save screens.
pub const SW_PLAYTIME: usize = 4304;
/// Seconds played in the whole game (system data) and in this session (0x48A9EB).
pub const SW_TOTALPLAYTIME: usize = 2001;
pub const SW_SESSIONTIME: usize = 2187;
/// Lines of the story scripts read at least once (0x46A28A).
pub const SW_READLINES: usize = 2003;
/// The scene's main thread, whose position the saves keep (0x4799E3).
pub const SW_MAINTHREAD: usize = 3304;
/// What wrote the slot loaded last ([`crate::save::SlotInfo::origin`]); an automatic save
/// of the same kind is skipped once, then it is cleared.
pub const SW_SAVEORIGIN: usize = 2112;
/// The slot the save screen picked: number and kind (1 normal, 2 quick).
pub const SW_SAVEMENUSLOT: usize = 3723;
pub const SW_SAVEMENUKIND: usize = 3724;
/// The TIP `SetDic` unlocked last (0x486090).
pub const SW_TIPID: usize = 2316;
/// Per page, 10 words apart: bit 2 of the first keeps `Mes` from taking save points.
pub const SW_MESWINDOWCONF0: usize = 4362;
/// Opacity of the choices, 0 to 0x100 by 0x10 a frame (`Select`, 0x47D678).
pub const SW_SELECTALPHA: usize = 2108;
/// The value `Sel(0)` passes to the choice menu (0x47D27F).
pub const SW_SELECTARG: usize = 2132;
/// A save point was reached (`Mes`, `Sel`, `AutoSave`).
pub const SF_SAVEPOINT: usize = 1206;
/// The working copy holds a save point to quick save; the quick save clears it.
pub const SF_SAVEMEMORY: usize = 1285;
/// No quick save: the system menu refuses it, automatic saves are off.
pub const SF_NOQUICKSAVE: usize = 1282;
/// The save icon of storage requests, cleared when the host answers (0x4817D7).
pub const SF_SAVING: usize = 1226;
/// Set while the choices fade (0x47D49F).
pub const SF_SELECTFADE: usize = 1286;
/// Per page: its line ended (`MesMain`, `Select(2)`), so the next `Mes` takes a save point.
pub const SF_LINEDONE0: usize = 1905;
/// Per page: skip the next save point (`Mes`, `Sel`) and keep `MesSetID`'s.
pub const SF_NOSAVEPOINT0: usize = 1288;
/// Per page: the line's auto wait is dropped (`MesMain`, 0x47C65D). Our name.
pub const SF_NOAUTOWAIT0: usize = 1294;
/// Bit 0: the game's messages may advance; bit 2: a menu is up (scripts set it).
pub const SW_GAMESTATE: usize = 2113;
/// The global system message shown, 0xFF for none (`Game.exe` 0x47F3EB); impacto calls it
/// `SW_SYSMESALPHA`, which in SG0 is word 3340. Our name.
pub const SW_GLOBALSYSMES: usize = 3370;
/// Opacity of the system message box, 0 to 0x100, faded by `SystemMes` 6 and 7
/// (`Game.exe` 0x48261B).
pub const SW_SYSMESALPHA: usize = 3340;
/// While set, `SystemMes(5)` does not wait (`Game.exe` 0x482600).
pub const SF_SYSMESNOWAIT: usize = 1805;
/// The interface is hidden: messages do not advance (impacto's name).
pub const SF_UIHIDDEN: usize = 1244;
/// Percentage of the game installed (consoles install while playing; on PC, always 100).
pub const SW_SINSTALL_ALL: usize = 3373;
pub const SW_SCRIPTNO0: usize = 4340;
pub const SW_BG1NO: usize = 4507;
pub const SW_CHA1NO: usize = 5109;
pub const SW_CHA1FACE: usize = 5112;
/// Words per background and per character in the blocks above.
pub const BG_STRUCT: usize = 40;
pub const CHA_STRUCT: usize = 40;
pub const SW_BGMREQNO: usize = 4310;
/// Looping effects asked for on channels 0 to 2, 0xFFFF for none (`SEplay`, 0x480FF9).
pub const SW_SEREQNO: usize = 4311;
/// Fade frames the next `BGMplay` or `BGMstop`, and `SEplay` or `SEstop`, take; the
/// instruction clears them (0x480D13, 0x480FD0).
pub const SW_BGMFADE: usize = 2190;
pub const SW_SEFADE: usize = 2191;
/// The music loops (0x480C9D): the load path passes it back to `BGMplay`. Our name.
pub const SF_BGMMODE: usize = 2484;
/// Sound is paused (`SNDpause`, 0x482251). Our name.
pub const SF_SOUNDPAUSE: usize = 1208;
/// Per character (capped at 31), the voice switch of the settings it follows (0x47C1B8).
pub const SW_VOICEMAP: usize = 2068;
/// Backgrounds and characters per layer: shown flag, 40-word record and surface, which
/// `BGswap` and `CHAswap` exchange (`Game.exe` 0x484E00, 0x485340).
pub const SF_BG1DISP: usize = 2400;
pub const SW_BG1POSX: usize = 4500;
pub const SW_BG1SURF: usize = 3400;
pub const SF_CHA1DISP: usize = 2410;
pub const SW_CHA1POSX: usize = 5100;
pub const SW_CHA1SURF: usize = 3450;

/// Per page: the line's mouths move (set when `Mes` shows a line, 0x47C5E7, cleared when
/// it ends, 0x47CB28); the renderer animates character layer `s` from the page's voice
/// while bit `s` of `SW_ANIME0CHANO + page` is set (0x43B540).
pub const SF_CHAANIME: usize = 1213;
/// Per page: the character operand of the line shown (0x47C2B5).
pub const SW_ANIME0CHANO: usize = 2100;
/// Also set while `ScriptLoad` or `LoadJump` reads a script (`Game.exe` 0x47FBDE).
pub const SF_SYSTEMMENUDISABLE2: usize = 1222;
pub const SF_TITLEEND: usize = 1241;
pub const SF_SHOWWAITICON: usize = 1251;
pub const SF_MESWINDOW0OPENFL: usize = 2502;

/// Movies, per player channel (0 or 1): flags `+ channel`, words `+ 20 * channel`.
pub const SF_MOVIE_DRAWWAIT: usize = 1236;
/// `Game.exe` 0x47DD53 (0x73B, 0x73C); impacto's 1823 is not SG0's.
pub const SF_MOVIEPLAY: usize = 1851;
pub const SF_MOVIECANCEL: usize = 1856;
/// Channel 0 only (0x47E11F).
pub const SF_MOVIELOADPLAYFL: usize = 2486;
/// The movie may be cancelled (0x47DD63: 2492 for channel 0, 2493 for 1).
pub const SF_MOVIEFL: usize = 2492;
/// While set, `PlayMovie` leaves the effect channels playing (0x47DDB5); our name.
pub const SF_MOVIEKEEPSE: usize = 2488;
pub const SW_MOVIE_PLAYNO: usize = 6333;
pub const SW_MOVIE_PLAYMODE: usize = 6334;
pub const SW_MOVIE_PLAYVIEW: usize = 6335;
pub const SW_MOVIE_LOADNO: usize = 6336;
pub const SW_MOVIEFRAME: usize = 6343;
pub const SW_MOVIETOTALFRAME: usize = 6345;

/// Title menu modes of Chaos;Child on PS4 (impacto's `TitleMenuMode::PS4`), also SG0's.
pub const TITLE_PRESS_TO_START: i32 = 1;
pub const TITLE_START_TRANSITION: i32 = 2;
pub const TITLE_MAIN: i32 = 3;

/// SG0's phone, not in impacto: while a script sets `SF_PHONEOPEN`, the engine steps
/// `SW_PHONEANIM` up to `PHONE_OPENED`, then down to 0 once the flag is cleared; the scripts
/// wait for both ends (`macrosys2.scx`, labels 345 and 355) and never write the steps.
pub const SF_PHONEOPEN: usize = 2600;
/// Set by `_system.scx` while the player uses the phone; lines wait (our name).
pub const SF_PHONEUSE: usize = 2605;
/// A line waits, so L2+R2 may open the phone (`MesMain`, `Game.exe` 0x47C668); our name.
pub const SF_PHONEKEY: usize = 1611;
pub const SW_PHONEANIM: usize = 6601;
pub const PHONE_OPENED: i32 = 29;

/// SG0's script loads (`Game.exe` 0x47FBB0, 0x480700), our names. While this flag is set,
/// `ScriptLoad` leaves the threads of its buffer and `LOAD_CLEARED_FLAGS` alone; the start
/// script sets it around the title screen.
pub const SF_LOADKEEPTHREADS: usize = 1262;
pub const LOAD_CLEARED_FLAGS: [usize; 6] = [1291, 1292, 1293, 1294, 1295, 1296];
/// Cancels a load before it starts: the buffer stays empty, its `SW_SCRIPTNO` takes 0xFFFF.
pub const SF_LOADCANCEL: usize = 1850;
/// Loads in progress.
pub const SW_LOADING: usize = 3329;
/// 1 while a picture loads (`BGload`, `CHAload`, `LoadPic`), which runs one at a time; 0
/// when it, or a script load, ends. Scripts test it.
pub const SW_LOADEND: usize = 3301;
/// Per background layer: its picture is loading (`Game.exe` 0x4845B3, 0x484CF6). Our name.
pub const SF_BGLOADING: usize = 1270;
/// `LoadJump` reads its script into this buffer before it replaces the thread's.
pub const LOAD_STAGING_BUFFER: usize = 8;
