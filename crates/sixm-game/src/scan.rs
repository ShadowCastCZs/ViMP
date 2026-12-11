//! Finds the game's native handlers by their shape (safe, on bytes).
//!
//! Every native handler of this build takes one context pointer and starts
//! with an argument-count check, `cmp dword [rcx+10h], 0` (`83 79 10 00`),
//! followed shortly by a `js` to a cold block that loads the native's 64-bit
//! id with `mov r64, imm64` (`48|49 B8..BF imm64`). Walking the function
//! table (`.pdata`) and matching that shape maps ids to handler RVAs without
//! running any game code. Technique as described by ViceHook (MIT,
//! github.com/0x000NULL/vicehook); this is an independent implementation.

use std::collections::HashMap;

use crate::pe::{u32_at, u64_at};

/// Bytes of each function searched for the argument-count check.
const HEAD: usize = 0x50;
/// Distance after the check within which the `js` must start.
const JS_WINDOW: usize = 12;
/// Bytes of the cold block searched for the id load.
const COLD: usize = 14;
/// Bytes the cold block must have inside `.text`.
const COLD_MIN: usize = 24;

/// Result of a scan.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Scan {
    /// Native id → handler RVA. Ids found more than once are left out.
    pub natives: HashMap<u64, u32>,
    /// Functions that matched the shape (bound or ambiguous).
    pub matched: usize,
    /// Ids dropped because several functions claimed them.
    pub ambiguous: usize,
}

/// Scans `.text` (`text`, starting at RVA `text_rva`) using the function
/// table `pdata` (12-byte `RUNTIME_FUNCTION` entries).
pub fn scan_natives(text: &[u8], text_rva: u32, pdata: &[u8]) -> Scan {
    let mut found: HashMap<u64, Option<u32>> = HashMap::new();
    let mut matched = 0usize;
    for entry in pdata.chunks_exact(12) {
        let (Some(begin), Some(end)) = (u32_at(entry, 0), u32_at(entry, 4)) else {
            continue;
        };
        if end <= begin || end - begin < 0x10 {
            continue;
        }
        let Some(start) = begin.checked_sub(text_rva).map(|o| o as usize) else {
            continue;
        };
        let len = ((end - begin) as usize).min(HEAD);
        let Some(id) = handler_id(text, start, len) else {
            continue;
        };
        matched += 1;
        found
            .entry(id)
            .and_modify(|rva| *rva = None)
            .or_insert(Some(begin));
    }
    let ambiguous = found.values().filter(|v| v.is_none()).count();
    Scan {
        natives: found
            .into_iter()
            .filter_map(|(id, rva)| Some((id, rva?)))
            .collect(),
        matched,
        ambiguous,
    }
}

/// The id of the handler at `text[start..start + len]`, if it has the shape.
fn handler_id(text: &[u8], start: usize, len: usize) -> Option<u64> {
    let head = text.get(start..start.checked_add(len)?)?;
    let mut from = 0;
    while let Some(pos) = find(head.get(from..)?, &[0x83, 0x79, 0x10, 0x00]) {
        let check = from + pos;
        if let Some(id) = after_check(text, start + check + 4) {
            return Some(id);
        }
        from = check + 1;
    }
    None
}

/// Looks for the `js` after the check at `at` and the id in its target.
fn after_check(text: &[u8], at: usize) -> Option<u64> {
    for i in at..at.checked_add(JS_WINDOW)? {
        let target = match (text.get(i)?, text.get(i + 1)) {
            (0x78, Some(rel)) => (i + 2).checked_add_signed(isize::from(*rel as i8)),
            (0x0f, Some(0x88)) => {
                let rel = i32::from_le_bytes(text.get(i + 2..i + 6)?.try_into().ok()?);
                (i + 6).checked_add_signed(isize::try_from(rel).ok()?)
            }
            _ => continue,
        };
        let target = target?;
        if target.checked_add(COLD_MIN)? > text.len() {
            return None;
        }
        return mov_imm64(text.get(target..target + COLD_MIN)?);
    }
    None
}

/// First `mov r64, imm64` (REX.W or REX.WB) starting in the first `COLD`
/// bytes of `cold`, its immediate.
fn mov_imm64(cold: &[u8]) -> Option<u64> {
    (0..COLD).find_map(|k| {
        let (rex, op) = (*cold.get(k)?, *cold.get(k + 1)?);
        if (rex == 0x48 || rex == 0x49) && (0xb8..=0xbf).contains(&op) {
            u64_at(cold, k + 2)
        } else {
            None
        }
    })
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Whether `rva` starts a function of the exception table `pdata` (an
/// engine address from notes must be a real function entry before a call).
pub fn is_function_start(pdata: &[u8], rva: u32) -> bool {
    pdata.chunks_exact(12).any(|e| {
        e.get(..4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
            == Some(rva)
    })
}
