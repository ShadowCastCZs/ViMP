//! 6M game adapter (spike S1): an in-process DLL for the Xbox Series build
//! of the game running under LarpCity, loaded from LarpCity's `mods`
//! folder. Standalone: it finds the game's native handlers itself and
//! ticks inside the game's script thread; no other hook or loader needed.
//!
//! Without settings it is a probe that logs what it can read and how often
//! it runs (`sixm-game.log` next to the DLL). With `sixm-game.cfg` and a dev
//! token it joins a 6M server: sends the own character (`PlayerState`),
//! shows the other players on taken-over game characters (`puppets`) and
//! follows the server's corrections. Safe modules build and test anywhere;
//! `ffi` (Windows) is the only place with `unsafe`.

pub mod config;
pub mod natives;
pub mod net;
pub mod pe;
pub mod probe;
pub mod puppets;
pub mod scan;
pub mod spawn;

#[cfg(windows)]
mod ffi;
