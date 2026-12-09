---
name: fuzz-run
description: Časově omezený cargo-fuzz dekodéru protokolu 6M, minimalizace pádu a vytvoření regresního testu.
model: sonnet
---

# fuzz-run

1. Předpoklady: nightly toolchain a `cargo-fuzz` (`rustup toolchain install nightly --profile minimal`, `cargo install cargo-fuzz --locked`). Target `decode` je v `fuzz/fuzz_targets/decode.rs` (samostatný workspace `fuzz/`).
   - **Windows (MSVC):** bez sanitizeru (`-s none`) to nejde slinkovat a s ASan potřebuje běh `clang_rt.asan_dynamic-x86_64.dll` na PATH, jinak skončí kódem `0xc0000135`. Najdi ji a přidej jen pro tento příkaz:
     ```
     find "/c/Program Files/Microsoft Visual Studio" -iname clang_rt.asan_dynamic-x86_64.dll | grep -i Hostx64/x64
     export PATH="<nejnovější nalezená složka>:$PATH"
     ```
   - **Linux s `cargo-fuzz` z `taiki-e/install-action`** (statická musl binárka): přidej `--target x86_64-unknown-linux-gnu`, jinak se builduje pro musl.
2. Spusť fuzz s časovým limitem (výchozí 120 s, na požádání víc); výstup do souboru, ukaž jen souhrn:
   ```
   cargo +nightly fuzz run decode -- -max_total_time=120 > "$TEMP/fuzz.log" 2>&1; echo exit $?
   grep -E "Done [0-9]+ runs|panicked|deadly signal|SUMMARY" "$TEMP/fuzz.log" | tail -n 5
   ```
   Při neúspěchu bez nálezu (build, DLL) ukaž `tail -n 8` logu. Složky `fuzz/corpus/` a `fuzz/artifacts/` nečti, jsou zakázané.
3. **Bez pádu:** napiš jednu větu (doba, počet běhů, pokud výstup udává) a skonči.
4. **Pád:**
   - minimalizuj vstup (`cargo +nightly fuzz tmin decode <cesta k artefaktu>`),
   - vypiš minimalizovaný vstup jako bajtové pole (hex) pro regresní test, soubor artefaktu nečti celý,
   - napiš **regresní test**, který na tomto vstupu dekodér vyvolá a očekává chybu (ne panic),
   - oprav dekodér (bounded čtení, kontrola mezí), test musí projít,
   - regresní test patří do `crates/sixm-proto/tests/malformed.rs` (helper `decode_any` odpovídá fuzz targetu),
   - pokud jde o bezpečnostní chybu, zapiš jednu řádku do `STATUS.md`.
5. Výstup uživateli: nález / bez nálezu, co se opravilo, název nového testu.
