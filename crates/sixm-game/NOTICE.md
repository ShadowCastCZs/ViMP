# Third-party notices – sixm-game

- **Native ids and argument shapes** in `src/natives.rs` come from the ViceHook native table (`data/`, generated `src/native_table.inc`), © Ethan Aldrich, licensed under **CC BY 4.0** (https://creativecommons.org/licenses/by/4.0/). Source: https://github.com/0x000NULL/vicehook. Changes: only the ids this crate calls are copied, as Rust constants.
- **Native handler scan technique** (`src/scan.rs`) follows the approach described by ViceHook (MIT License, © 2026 Ethan Aldrich). The code here is an independent implementation; no ViceHook code is included.
- **Spawn research facts** in `src/spawn.rs` (create-native cell layouts, engine helper addresses for one build, script-heap and task offsets, type hashes, model keys) come from ViceHook's research notes and sources (`docs/SPAWNING.md`, `src/spawn.cpp`; MIT License, © 2026 Ethan Aldrich; native data CC BY 4.0). The code here is an independent implementation; no ViceHook code is included.
- The game, LarpCity (GPL-3.0) and ViceHook are not part of this repository and are not linked; `sixm-game` only runs inside the game process the user starts.
