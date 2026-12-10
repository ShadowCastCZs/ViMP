//! 6M game adapter (spike S1): an in-process DLL for the Xbox Series build
//! of the game running under LarpCity, loaded from LarpCity's `mods`
//! folder. Standalone: it finds the game's native handlers itself and
//! ticks inside the game's script thread; no other hook or loader needed.
//!
//! Today it is a read-only probe that logs what it can read and how often
//! it runs (`sixm-game.log` next to the DLL). Safe modules (`pe`, `scan`,
//! `probe`) build and test anywhere; `ffi` (Windows) is the only place with
//! `unsafe`.

pub mod natives;
pub mod pe;
pub mod probe;
pub mod scan;

#[cfg(windows)]
mod ffi;
