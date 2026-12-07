//! System data: what outlives a playthrough (`Game.exe` 0x3820 bytes at 0x199FF30, written
//! by 0x47A730 and read by 0x47A3E0).

use super::codec::{self, Reader, Writer};
use super::{CONFIG_LEN, ConfigBytes, SaveError};

/// Flag bytes of flags 800 to 1199 (system data +0x80) and 3680 to 3999 (+0xB2).
pub(crate) const FLAGS_A: std::ops::Range<usize> = 100..150;
pub(crate) const FLAGS_B: std::ops::Range<usize> = 460..500;
/// `$W[1600..2100)` (+0xDC and +0x71C).
pub(crate) const WORDS: std::ops::Range<usize> = 1600..2100;

/// CG flags (`SetEVflag`, a byte each at 0x2EE71A4, saved 8 to a byte at +0xC16).
pub(crate) const CGS: usize = 1200;
/// Music tracks heard (bytes at 0x2EE7120, +0xCAC): the music mode's unlocks.
pub(crate) const TRACKS: usize = 100;
/// TIPS states, 3 bits per tip (0x2EE7188, +0x3420).
pub(crate) const TIP_BYTES: usize = 0x400;
/// The new-TIPS list (u16 ids at 0x16DABB8, count at 0x16DAE10; +0x97C and +0xBD4).
pub(crate) const NEW_TIPS: usize = 300;
/// Scripts and lines a saved read-line set may name; SG0 has about 200 scripts of at most a
/// few thousand lines.
const MAX_SCRIPTS: u32 = 4096;
const MAX_LINE_BYTES: u32 = 0x2000;

/// Lines read, a bit per string of each script. The game numbers every line of the game
/// with a table compiled into it (0x5C9D40) and keeps 80,000 bits (+0xD10); here each
/// script gets its own bits, sized by its string count when it is first read from.
#[derive(Clone, Default)]
pub(crate) struct ReadLines {
    scripts: Vec<Box<[u8]>>,
}

impl ReadLines {
    pub(crate) fn get(&self, script: u32, line: u16) -> bool {
        self.scripts
            .get(script as usize)
            .and_then(|bits| bits.get(usize::from(line / 8)))
            .is_some_and(|b| b >> (line % 8) & 1 == 1)
    }

    /// Lines of a script read.
    pub(crate) fn count(&self, script: u32) -> u32 {
        self.scripts
            .get(script as usize)
            .map_or(0, |bits| bits.iter().map(|b| b.count_ones()).sum())
    }

    /// Marks a line read; `lines` is the script's string count. Returns whether it was new.
    /// Allocates the first time a script is read from (once per script).
    pub(crate) fn mark(&mut self, script: u32, line: u16, lines: usize) -> bool {
        let s = script as usize;
        if self.scripts.len() <= s {
            self.scripts.resize_with(s + 1, Default::default);
        }
        let bits = &mut self.scripts[s];
        let byte = usize::from(line / 8);
        if bits.len() <= byte {
            let len = lines.max(usize::from(line) + 1).div_ceil(8);
            let mut grown = vec![0; len].into_boxed_slice();
            grown[..bits.len()].copy_from_slice(bits);
            *bits = grown;
        }
        let mask = 1 << (line % 8);
        let new = bits[byte] & mask == 0;
        bits[byte] |= mask;
        new
    }
}

/// System data the VM's memory does not already hold.
#[derive(Clone)]
pub(crate) struct SystemData {
    pub(crate) config: ConfigBytes,
    pub(crate) new_tips: [u16; NEW_TIPS],
    pub(crate) new_tips_len: usize,
    /// Quick save slots, the most recent first (0x2ED0700, +0xBD6).
    pub(crate) quick_order: [u8; super::SLOTS],
    pub(crate) cgs: [u8; CGS / 8],
    pub(crate) tracks: [u8; TRACKS],
    pub(crate) tips: [u8; TIP_BYTES],
    pub(crate) read: ReadLines,
}

impl Default for SystemData {
    fn default() -> Self {
        Self {
            config: ConfigBytes::default(),
            new_tips: [0; NEW_TIPS],
            new_tips_len: 0,
            quick_order: std::array::from_fn(|i| i as u8),
            cgs: [0; CGS / 8],
            tracks: [0; TRACKS],
            tips: [0; TIP_BYTES],
            read: ReadLines::default(),
        }
    }
}

const MAGIC: [u8; 4] = *b"S0SY";
/// Bound of an unpacked system blob.
const MAX_RAW: usize = 1 << 22;

impl SystemData {
    /// Encodes the system data and the VM memory it covers into `out`.
    pub(crate) fn encode(
        &self,
        flags: &[u8],
        globals: &[i32],
        raw: &mut Vec<u8>,
        out: &mut Vec<u8>,
    ) {
        raw.clear();
        let mut w = Writer::new(raw);
        w.bytes(&flags[FLAGS_A]);
        w.bytes(&flags[FLAGS_B]);
        w.ints(&globals[WORDS]);
        w.bytes(&self.config.0);
        // Lossless: at most NEW_TIPS ids.
        w.uint(self.new_tips_len as u32);
        for &tip in &self.new_tips[..self.new_tips_len] {
            w.uint(u32::from(tip));
        }
        w.bytes(&self.quick_order);
        w.bytes(&self.cgs);
        w.bytes(&self.tracks);
        w.bytes(&self.tips);
        let read = &self.read.scripts;
        w.uint(read.iter().filter(|bits| !bits.is_empty()).count() as u32);
        for (script, bits) in read.iter().enumerate().filter(|(_, b)| !b.is_empty()) {
            // Lossless: script ids are u32 and bit sets at most MAX_LINE_BYTES.
            w.uint(script as u32);
            w.uint(bits.len() as u32);
            w.bytes(bits);
        }
        codec::seal(MAGIC, &[], raw, out);
    }

    /// Decodes a system blob: the data it holds outside VM memory, and the VM memory it
    /// covers, written only once the whole blob is known good.
    pub(crate) fn decode(
        blob: &[u8],
        flags: &mut [u8],
        globals: &mut [i32],
        raw: &mut Vec<u8>,
    ) -> Result<Self, SaveError> {
        codec::open(MAGIC, 0, MAX_RAW, blob, raw)?;
        let mut r = Reader::new(raw);
        let mut flags_a = [0; 50];
        let mut flags_b = [0; 40];
        let mut words = [0; 500];
        r.fill(&mut flags_a)?;
        r.fill(&mut flags_b)?;
        r.ints(&mut words)?;
        let mut data = Self::default();
        r.fill(&mut data.config.0)?;
        data.new_tips_len = r.uint()? as usize;
        if data.new_tips_len > NEW_TIPS {
            return Err(SaveError::Corrupt);
        }
        for tip in &mut data.new_tips[..data.new_tips_len] {
            *tip = u16::try_from(r.uint()?).map_err(|_| SaveError::Corrupt)?;
        }
        r.fill(&mut data.quick_order)?;
        let mut seen = 0u64;
        for &slot in &data.quick_order {
            if usize::from(slot) >= super::SLOTS || seen >> slot & 1 == 1 {
                return Err(SaveError::Corrupt);
            }
            seen |= 1 << slot;
        }
        r.fill(&mut data.cgs)?;
        r.fill(&mut data.tracks)?;
        r.fill(&mut data.tips)?;
        let scripts = r.uint()?;
        let mut last = None;
        for _ in 0..scripts {
            let script = r.uint()?;
            let len = r.uint()?;
            if script >= MAX_SCRIPTS || len > MAX_LINE_BYTES || last >= Some(script) {
                return Err(SaveError::Corrupt);
            }
            last = Some(script);
            let read = &mut data.read.scripts;
            read.resize_with(script as usize + 1, Default::default);
            read[script as usize] = r.bytes(len as usize)?.into();
        }
        r.finish()?;
        flags[FLAGS_A].copy_from_slice(&flags_a);
        flags[FLAGS_B].copy_from_slice(&flags_b);
        globals[WORDS].copy_from_slice(&words);
        Ok(data)
    }
}

const _: () = assert!(CONFIG_LEN == 100);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_lines_grow_per_script_and_say_what_is_new() {
        let mut read = ReadLines::default();
        assert!(!read.get(20, 5));
        assert!(read.mark(20, 5, 10));
        assert!(!read.mark(20, 5, 10));
        assert!(read.get(20, 5));
        assert!(!read.get(20, 6));
        // A line past the string count still fits.
        assert!(read.mark(20, 300, 10));
        assert!(read.get(20, 5) && read.get(20, 300));
        assert!(!read.get(3, 0));
    }
}
