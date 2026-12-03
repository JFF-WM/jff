//! Colour emoji out of a bitmap emoji font (`NotoColorEmoji.ttf`): which glyph a piece of text
//! is, and the PNG picture of that glyph.
//!
//! The font keeps its pictures as PNGs in the `CBDT` table, found through the index in `CBLC`.
//! It keeps flags, skin tones and joined emoji (family, couple) as ligatures in `GSUB`. This
//! reads just that much: `cmap` format 12, `GSUB` ligature lookups, `CBLC` index formats 1 and 3
//! and `CBDT` image formats 17 and 18. A font that keeps its colour somewhere else (`COLR`,
//! `sbix`, `SVG `) is refused, there is nothing to read in it.
//!
//! The small tables are copied into memory. The pictures, 10 MB of them, stay in the file and
//! are read one at a time. Every read is bounds-checked: a broken file gives `None`, not a
//! panic.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

/// The biggest table this copies into memory. `GSUB` is 50 KB in Noto Color Emoji.
const MAX_TABLE: usize = 16 << 20;
/// The biggest picture this reads. Noto's are about 10 KB.
const MAX_PICTURE: usize = 1 << 20;

fn be16(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Where the pictures are: the `CBDT` table, in memory or still in the file.
enum Images {
    Memory(Vec<u8>),
    File { file: File, base: u64 },
}

impl Images {
    /// `len` bytes at `at`, counted from the start of the `CBDT` table.
    fn read(&self, at: usize, len: usize) -> Option<Vec<u8>> {
        if len > MAX_PICTURE {
            return None;
        }
        match self {
            Images::Memory(data) => Some(data.get(at..at.checked_add(len)?)?.to_vec()),
            Images::File { file, base } => {
                let mut out = vec![0u8; len];
                file.read_exact_at(&mut out, base.checked_add(at as u64)?)
                    .ok()?;
                Some(out)
            }
        }
    }
}

pub struct ColorFont {
    cmap: Vec<u8>,
    /// Where the format 12 subtable starts in `cmap`.
    cmap_group: usize,
    /// Empty when the font has no `GSUB`: then only single emoji are found.
    gsub: Vec<u8>,
    cblc: Vec<u8>,
    images: Images,
}

/// The offset and length of table `tag`, from the table records that follow the font header.
fn find_table(records: &[u8], tag: &[u8; 4]) -> Option<(usize, usize)> {
    records
        .chunks_exact(16)
        .find(|record| &record[..4] == tag)
        .map(|record| {
            let offset = u32::from_be_bytes([record[8], record[9], record[10], record[11]]);
            let length = u32::from_be_bytes([record[12], record[13], record[14], record[15]]);
            (offset as usize, length as usize)
        })
}

fn slice_of<'a>(data: &'a [u8], records: &[u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
    let (offset, length) = find_table(records, tag)?;
    data.get(offset..offset.checked_add(length)?)
}

/// Where the format 12 (full Unicode) subtable starts in a `cmap` table.
fn find_cmap12(cmap: &[u8]) -> Option<usize> {
    let count = usize::from(be16(cmap, 2)?);
    (0..count).find_map(|i| {
        let record = 4 + 8 * i;
        let offset = be32(cmap, record + 4)? as usize;
        (be16(cmap, offset)? == 12).then_some(offset)
    })
}

/// The position of `glyph` in a `Coverage` table, if it is covered.
fn coverage_index(data: &[u8], at: usize, glyph: u16) -> Option<usize> {
    let count = usize::from(be16(data, at + 2)?);
    match be16(data, at)? {
        1 => {
            let (mut low, mut high) = (0usize, count);
            while low < high {
                let mid = (low + high) / 2;
                let value = be16(data, at + 4 + 2 * mid)?;
                if glyph < value {
                    high = mid;
                } else if glyph > value {
                    low = mid + 1;
                } else {
                    return Some(mid);
                }
            }
            None
        }
        2 => (0..count).find_map(|i| {
            let range = at + 4 + 6 * i;
            let (start, end) = (be16(data, range)?, be16(data, range + 2)?);
            let first = usize::from(be16(data, range + 4)?);
            (start <= glyph && glyph <= end).then(|| first + usize::from(glyph - start))
        }),
        _ => None,
    }
}

/// The glyph a ligature subtable at `sub` makes of exactly `glyphs`.
fn ligature_in(gsub: &[u8], sub: usize, glyphs: &[u16]) -> Option<u16> {
    if be16(gsub, sub)? != 1 {
        return None;
    }
    let covered = coverage_index(gsub, sub + usize::from(be16(gsub, sub + 2)?), glyphs[0])?;
    if covered >= usize::from(be16(gsub, sub + 4)?) {
        return None;
    }
    let set = sub + usize::from(be16(gsub, sub + 6 + 2 * covered)?);
    let ligatures = usize::from(be16(gsub, set)?);
    for k in 0..ligatures {
        let Some(offset) = be16(gsub, set + 2 + 2 * k) else {
            continue;
        };
        let ligature = set + usize::from(offset);
        let (Some(made), Some(components)) = (be16(gsub, ligature), be16(gsub, ligature + 2))
        else {
            continue;
        };
        // The count includes the first glyph, which the coverage already matched.
        if usize::from(components) != glyphs.len() {
            continue;
        }
        let rest_match = glyphs[1..]
            .iter()
            .enumerate()
            .all(|(j, &want)| be16(gsub, ligature + 4 + 2 * j) == Some(want));
        if rest_match {
            return Some(made);
        }
    }
    None
}

impl ColorFont {
    /// Reads the tables this needs from the font file at `path`.
    pub fn open(path: &Path) -> Option<ColorFont> {
        let file = File::open(path).ok()?;
        let mut head = [0u8; 12];
        file.read_exact_at(&mut head, 0).ok()?;
        if &head[..4] == b"ttcf" {
            return None;
        }
        let count = usize::from(u16::from_be_bytes([head[4], head[5]]));
        let mut records = vec![0u8; count * 16];
        file.read_exact_at(&mut records, 12).ok()?;
        let read = |tag: &[u8; 4]| -> Option<Vec<u8>> {
            let (offset, length) = find_table(&records, tag)?;
            if length > MAX_TABLE {
                return None;
            }
            let mut out = vec![0u8; length];
            file.read_exact_at(&mut out, offset as u64).ok()?;
            Some(out)
        };
        let cmap = read(b"cmap")?;
        let gsub = read(b"GSUB").unwrap_or_default();
        let cblc = read(b"CBLC")?;
        let (base, _) = find_table(&records, b"CBDT")?;
        ColorFont::assemble(
            cmap,
            gsub,
            cblc,
            Images::File {
                file,
                base: base as u64,
            },
        )
    }

    /// The same from a whole font held in memory.
    pub fn from_bytes(data: &[u8]) -> Option<ColorFont> {
        if data.get(..4)? == b"ttcf" {
            return None;
        }
        let count = usize::from(be16(data, 4)?);
        let records = data.get(12..12usize.checked_add(count.checked_mul(16)?)?)?;
        let cmap = slice_of(data, records, b"cmap")?.to_vec();
        let gsub = slice_of(data, records, b"GSUB")
            .map(|table| table.to_vec())
            .unwrap_or_default();
        let cblc = slice_of(data, records, b"CBLC")?.to_vec();
        let cbdt = slice_of(data, records, b"CBDT")?.to_vec();
        ColorFont::assemble(cmap, gsub, cblc, Images::Memory(cbdt))
    }

    fn assemble(cmap: Vec<u8>, gsub: Vec<u8>, cblc: Vec<u8>, images: Images) -> Option<ColorFont> {
        let cmap_group = find_cmap12(&cmap)?;
        // At least one strike of pictures.
        if be32(&cblc, 4)? == 0 {
            return None;
        }
        Some(ColorFont {
            cmap,
            cmap_group,
            gsub,
            cblc,
            images,
        })
    }

    /// The glyph of one code point.
    fn glyph_of(&self, code: u32) -> Option<u16> {
        let groups = be32(&self.cmap, self.cmap_group + 12)? as usize;
        let (mut low, mut high) = (0usize, groups);
        while low < high {
            let mid = (low + high) / 2;
            let at = self.cmap_group + 16 + 12 * mid;
            let (start, end, first) = (
                be32(&self.cmap, at)?,
                be32(&self.cmap, at + 4)?,
                be32(&self.cmap, at + 8)?,
            );
            if code < start {
                high = mid;
            } else if code > end {
                low = mid + 1;
            } else {
                let glyph = u16::try_from(first.checked_add(code - start)?).ok()?;
                return (glyph != 0).then_some(glyph);
            }
        }
        None
    }

    /// The glyph for `text`: one emoji, or a sequence (flag, skin tone, family, keycap) the font
    /// joins into one glyph. The variation selectors do not count, the font has no use for them.
    pub fn glyph_for(&self, text: &str) -> Option<u16> {
        let mut glyphs = Vec::new();
        for c in text.chars().filter(|&c| c != '\u{fe0f}' && c != '\u{fe0e}') {
            glyphs.push(self.glyph_of(u32::from(c))?);
        }
        match glyphs.as_slice() {
            [] => None,
            [one] => Some(*one),
            many => self.ligature(many),
        }
    }

    /// The glyph the font makes of `glyphs` in one of its ligature lookups.
    fn ligature(&self, glyphs: &[u16]) -> Option<u16> {
        let gsub = &self.gsub[..];
        let list = usize::from(be16(gsub, 8)?);
        let count = usize::from(be16(gsub, list)?);
        for i in 0..count {
            let Some(offset) = be16(gsub, list + 2 + 2 * i) else {
                continue;
            };
            let lookup = list + usize::from(offset);
            let (Some(kind), Some(subtables)) = (be16(gsub, lookup), be16(gsub, lookup + 4)) else {
                continue;
            };
            for s in 0..usize::from(subtables) {
                let Some(offset) = be16(gsub, lookup + 6 + 2 * s) else {
                    continue;
                };
                let mut sub = lookup + usize::from(offset);
                let mut kind = kind;
                // Extension lookups hold the real subtable further away.
                if kind == 7 {
                    let (Some(real), Some(delta)) = (be16(gsub, sub + 2), be32(gsub, sub + 4))
                    else {
                        continue;
                    };
                    kind = real;
                    sub += delta as usize;
                }
                if kind != 4 {
                    continue;
                }
                if let Some(glyph) = ligature_in(gsub, sub, glyphs) {
                    return Some(glyph);
                }
            }
        }
        None
    }

    /// The PNG of `glyph`.
    pub fn png(&self, glyph: u16) -> Option<Vec<u8>> {
        let cblc = &self.cblc[..];
        let strikes = be32(cblc, 4)? as usize;
        for strike in 0..strikes.min(16) {
            let record = 8 + 48 * strike;
            let array = be32(cblc, record)? as usize;
            let tables = be32(cblc, record + 8)? as usize;
            for table in 0..tables.min(1 << 16) {
                let entry = array + 8 * table;
                let (first, last) = (be16(cblc, entry)?, be16(cblc, entry + 2)?);
                if glyph < first || glyph > last {
                    continue;
                }
                let sub = array + be32(cblc, entry + 4)? as usize;
                if let Some(png) = self.picture(sub, usize::from(glyph - first)) {
                    return Some(png);
                }
            }
        }
        None
    }

    /// The picture number `index` of the index subtable at `sub`.
    fn picture(&self, sub: usize, index: usize) -> Option<Vec<u8>> {
        let cblc = &self.cblc[..];
        let (index_format, image_format) = (be16(cblc, sub)?, be16(cblc, sub + 2)?);
        let base = be32(cblc, sub + 4)? as usize;
        let (start, end) = match index_format {
            1 => (
                be32(cblc, sub + 8 + 4 * index)? as usize,
                be32(cblc, sub + 12 + 4 * index)? as usize,
            ),
            3 => (
                usize::from(be16(cblc, sub + 8 + 2 * index)?),
                usize::from(be16(cblc, sub + 10 + 2 * index)?),
            ),
            _ => return None,
        };
        // Equal offsets: the glyph has no picture.
        if end <= start {
            return None;
        }
        // The glyph metrics come first: 5 bytes (format 17) or 8 (format 18).
        let metrics = match image_format {
            17 => 5,
            18 => 8,
            _ => return None,
        };
        let at = base.checked_add(start)?;
        let head = self.images.read(at, metrics + 4)?;
        let length = be32(&head, metrics)? as usize;
        self.images.read(at + metrics + 4, length)
    }
}
