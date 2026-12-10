//! Minimal PE32+ header reading from bytes (safe, bounds-checked). Only
//! what finding the game image and its native handlers needs.

/// One section header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: [u8; 8],
    pub virtual_address: u32,
    pub virtual_size: u32,
}

impl Section {
    pub fn is(&self, name: &str) -> bool {
        let n = name.as_bytes();
        n.len() <= 8
            && self.name.starts_with(n)
            && self
                .name
                .get(n.len()..)
                .is_none_or(|rest| rest.iter().all(|b| *b == 0))
    }

    pub fn contains_rva(&self, rva: u32) -> bool {
        rva >= self.virtual_address && rva - self.virtual_address < self.virtual_size
    }
}

/// A data directory entry (RVA and size).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Directory {
    pub rva: u32,
    pub size: u32,
}

/// The parts of the headers we use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Headers {
    pub time_date_stamp: u32,
    pub size_of_image: u32,
    pub exception: Directory,
    pub debug: Directory,
    pub sections: Vec<Section>,
}

impl Headers {
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.is(name))
    }
}

/// Largest header area read (the PE headers fit in the first page).
pub const HEADER_BYTES: usize = 0x1000;
const MAX_SECTIONS: usize = 96;

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(off..off.checked_add(2)?)?.try_into().ok()?,
    ))
}

pub fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(off..off.checked_add(4)?)?.try_into().ok()?,
    ))
}

pub fn u64_at(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(off..off.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// Parses the DOS, NT and section headers of a 64-bit image from its first
/// bytes. `None` for anything that is not a well-formed PE32+.
pub fn parse_headers(b: &[u8]) -> Option<Headers> {
    if b.get(0..2)? != b"MZ" {
        return None;
    }
    let nt = usize::try_from(u32_at(b, 0x3c)?).ok()?;
    if b.get(nt..nt.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let file = nt.checked_add(4)?;
    let n_sections = usize::from(u16_at(b, file.checked_add(2)?)?);
    let time_date_stamp = u32_at(b, file.checked_add(4)?)?;
    let opt_size = usize::from(u16_at(b, file.checked_add(16)?)?);
    let opt = file.checked_add(20)?;
    if u16_at(b, opt)? != 0x20b {
        return None; // not PE32+
    }
    let size_of_image = u32_at(b, opt.checked_add(56)?)?;
    let dir = |index: usize| -> Option<Directory> {
        let at = opt.checked_add(112)?.checked_add(index.checked_mul(8)?)?;
        Some(Directory {
            rva: u32_at(b, at)?,
            size: u32_at(b, at.checked_add(4)?)?,
        })
    };
    let exception = dir(3)?;
    let debug = dir(6)?;
    if n_sections > MAX_SECTIONS {
        return None;
    }
    let first = opt.checked_add(opt_size)?;
    let mut sections = Vec::with_capacity(n_sections);
    for i in 0..n_sections {
        let at = first.checked_add(i.checked_mul(40)?)?;
        let name: [u8; 8] = b.get(at..at.checked_add(8)?)?.try_into().ok()?;
        sections.push(Section {
            name,
            virtual_size: u32_at(b, at.checked_add(8)?)?,
            virtual_address: u32_at(b, at.checked_add(12)?)?,
        });
    }
    Some(Headers {
        time_date_stamp,
        size_of_image,
        exception,
        debug,
        sections,
    })
}

/// PDB path of a CodeView (`RSDS`) record, from the debug directory bytes
/// and a reader of image memory by RVA.
pub fn codeview_pdb(
    debug_dir: &[u8],
    read: impl Fn(u32, usize) -> Option<Vec<u8>>,
) -> Option<String> {
    // IMAGE_DEBUG_DIRECTORY entries are 28 bytes; type 2 = CodeView.
    for entry in debug_dir.chunks_exact(28) {
        if u32_at(entry, 12)? != 2 {
            continue;
        }
        let size = usize::try_from(u32_at(entry, 16)?).ok()?;
        let rva = u32_at(entry, 20)?;
        if !(24..=1024).contains(&size) {
            continue;
        }
        let rec = read(rva, size)?;
        if rec.get(0..4)? != b"RSDS" {
            continue;
        }
        let path = rec.get(24..)?;
        let end = path.iter().position(|c| *c == 0).unwrap_or(path.len());
        return Some(String::from_utf8_lossy(path.get(..end)?).into_owned());
    }
    None
}
