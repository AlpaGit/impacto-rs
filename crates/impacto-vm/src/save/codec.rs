//! Our storage format, not the game's: each blob is a magic, a version byte, a plain header,
//! a payload and a CRC-32 of everything before it.
//!
//! The payload is written as a stream of bytes and LEB128 varints (zigzag for signed words),
//! then packed by runs of zero bytes: most script words are 0 and the rest are small, so a
//! save of 3,600 words and 150 flag bytes takes a few hundred bytes instead of the game's
//! 0x7DA0. The same state always gives the same bytes.

use super::SaveError;

/// Version of every blob this code writes; it reads only this one. 2: entries carry the
/// phone; 3: its input box, and of the conversation only where it starts.
pub(super) const VERSION: u8 = 3;

/// Appends to the raw payload.
pub(super) struct Writer<'a> {
    out: &'a mut Vec<u8>,
}

impl<'a> Writer<'a> {
    pub(super) fn new(out: &'a mut Vec<u8>) -> Self {
        Self { out }
    }

    pub(super) fn bytes(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    pub(super) fn uint(&mut self, mut value: u32) {
        while value >= 0x80 {
            self.out.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.out.push(value as u8);
    }

    pub(super) fn int(&mut self, value: i32) {
        self.uint(((value << 1) ^ (value >> 31)) as u32);
    }

    pub(super) fn ints(&mut self, values: &[i32]) {
        for &v in values {
            self.int(v);
        }
    }
}

/// Reads a raw payload back.
pub(super) struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub(super) fn bytes(&mut self, n: usize) -> Result<&'a [u8], SaveError> {
        let end = self.at.checked_add(n).ok_or(SaveError::Truncated)?;
        let bytes = self.data.get(self.at..end).ok_or(SaveError::Truncated)?;
        self.at = end;
        Ok(bytes)
    }

    pub(super) fn fill(&mut self, out: &mut [u8]) -> Result<(), SaveError> {
        out.copy_from_slice(self.bytes(out.len())?);
        Ok(())
    }

    pub(super) fn uint(&mut self) -> Result<u32, SaveError> {
        let mut value = 0u32;
        for shift in (0..35).step_by(7) {
            let byte = *self.data.get(self.at).ok_or(SaveError::Truncated)?;
            self.at += 1;
            let bits = u32::from(byte & 0x7F);
            if shift == 28 && bits > 0xF {
                return Err(SaveError::Corrupt);
            }
            value |= bits << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(SaveError::Corrupt)
    }

    pub(super) fn int(&mut self) -> Result<i32, SaveError> {
        let v = self.uint()?;
        Ok((v >> 1) as i32 ^ -((v & 1) as i32))
    }

    pub(super) fn ints(&mut self, out: &mut [i32]) -> Result<(), SaveError> {
        for slot in out {
            *slot = self.int()?;
        }
        Ok(())
    }

    /// The payload must end where its reader stopped.
    pub(super) fn finish(&self) -> Result<(), SaveError> {
        if self.at == self.data.len() {
            Ok(())
        } else {
            Err(SaveError::Corrupt)
        }
    }
}

/// Packs `raw` as pairs of varints, zero bytes skipped then bytes copied, the copied bytes
/// following their count. A lone zero inside copied bytes stays there: a run costs two bytes.
fn pack(raw: &[u8], out: &mut Vec<u8>) {
    let mut i = 0;
    while i < raw.len() {
        let zeros = raw[i..].iter().take_while(|&&b| b == 0).count();
        i += zeros;
        let start = i;
        while i < raw.len() && !(raw[i] == 0 && raw.get(i + 1).is_none_or(|&b| b == 0)) {
            i += 1;
        }
        // Lossless: payloads are far below 4 GiB (`MAX_RAW`).
        Writer::new(out).uint(zeros as u32);
        Writer::new(out).uint((i - start) as u32);
        out.extend_from_slice(&raw[start..i]);
    }
}

/// Unpacks into `out`, at most `limit` bytes.
fn unpack(packed: &[u8], limit: usize, out: &mut Vec<u8>) -> Result<(), SaveError> {
    out.clear();
    let mut r = Reader::new(packed);
    while r.at < packed.len() {
        let zeros = r.uint()? as usize;
        if zeros > limit - out.len() {
            return Err(SaveError::Corrupt);
        }
        out.resize(out.len() + zeros, 0);
        let n = r.uint()? as usize;
        if n > limit - out.len() {
            return Err(SaveError::Corrupt);
        }
        out.extend_from_slice(r.bytes(n)?);
    }
    Ok(())
}

/// Bytes before the payload: magic and version.
const PREFIX: usize = 5;

/// Writes a whole blob into `out` (cleared first): `header` stays plain, `raw` is packed.
pub(super) fn seal(magic: [u8; 4], header: &[u8], raw: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(&magic);
    out.push(VERSION);
    out.extend_from_slice(header);
    pack(raw, out);
    let crc = crc32(out);
    out.extend_from_slice(&crc.to_le_bytes());
}

/// Rewrites the CRC of a sealed blob after a change to its header.
pub(super) fn reseal(blob: &mut [u8]) {
    let (body, crc) = blob.split_at_mut(blob.len() - 4);
    crc.copy_from_slice(&crc32(body).to_le_bytes());
}

/// Checks a blob and returns its header and its unpacked payload, in `raw`.
pub(super) fn open<'b>(
    magic: [u8; 4],
    header_len: usize,
    limit: usize,
    blob: &'b [u8],
    raw: &mut Vec<u8>,
) -> Result<&'b [u8], SaveError> {
    let header = header(magic, header_len, blob)?;
    unpack(&blob[PREFIX + header_len..blob.len() - 4], limit, raw)?;
    Ok(header)
}

/// Checks a blob and returns its plain header, without unpacking the payload.
pub(super) fn header(magic: [u8; 4], header_len: usize, blob: &[u8]) -> Result<&[u8], SaveError> {
    if blob.len() < PREFIX + header_len + 4 || blob[..4] != magic {
        return Err(SaveError::NotASave);
    }
    if blob[4] != VERSION {
        return Err(SaveError::Version(blob[4]));
    }
    let (body, crc) = blob.split_at(blob.len() - 4);
    if crc32(body).to_le_bytes() != crc {
        return Err(SaveError::Checksum);
    }
    Ok(&blob[PREFIX..PREFIX + header_len])
}

/// CRC-32 (IEEE 802.3), table built at compile time.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, &b| {
        CRC_TABLE[usize::from(crc as u8 ^ b)] ^ (crc >> 8)
    })
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn varints_round_trip_at_the_edges() {
        let values = [0, 1, -1, 63, -64, 64, i32::MAX, i32::MIN, 300, -300];
        let mut raw = Vec::new();
        Writer::new(&mut raw).ints(&values);
        let mut back = [0; 10];
        let mut r = Reader::new(&raw);
        r.ints(&mut back).unwrap();
        r.finish().unwrap();
        assert_eq!(back, values);
        // Zero and small words take one byte each.
        assert_eq!(raw[0], 0);
        assert_eq!(raw[1], 2);
    }

    #[test]
    fn packing_round_trips_and_squeezes_zero_runs() {
        let mut raw = vec![0u8; 5000];
        raw[10] = 7;
        raw[11] = 0;
        raw[12] = 9;
        raw[4999] = 1;
        let mut blob = Vec::new();
        seal(*b"TEST", b"hd", &raw, &mut blob);
        assert!(blob.len() < 40, "{} bytes", blob.len());
        let mut back = Vec::new();
        let header = open(*b"TEST", 2, 5000, &blob, &mut back).unwrap();
        assert_eq!(header, b"hd");
        assert_eq!(back, raw);
    }

    #[test]
    fn a_changed_byte_fails_the_checksum() {
        let mut blob = Vec::new();
        seal(*b"TEST", &[], &[1, 2, 3], &mut blob);
        blob[6] ^= 1;
        let mut raw = Vec::new();
        assert!(matches!(
            open(*b"TEST", 0, 16, &blob, &mut raw),
            Err(SaveError::Checksum)
        ));
    }

    #[test]
    fn a_payload_past_its_limit_is_refused() {
        let mut blob = Vec::new();
        seal(*b"TEST", &[], &[0; 100], &mut blob);
        let mut raw = Vec::new();
        assert!(matches!(
            open(*b"TEST", 0, 99, &blob, &mut raw),
            Err(SaveError::Corrupt)
        ));
    }
}
