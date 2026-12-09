---
name: fuzz-run
description: Časově omezený cargo-fuzz dekodéru protokolu 6M, minimalizace pádu a vytvoření regresního testu.
model: sonnet
---

# fuzz-run

1. Spusť fuzz s časovým limitem (výchozí 120 s, na požádání víc):
   ```
   cargo +nightly fuzz run decode -- -max_total_time=120 2>&1 | tail -n 30
   ```
   (Název targetu uprav podle repozitáře.) Složky `fuzz/corpus/` a `fuzz/artifacts/` nečti, jsou zakázané.
2. **Bez pádu:** napiš jednu větu (doba, počet běhů, pokud výstup udává) a skonči.
3. **Pád:**
   - minimalizuj vstup (`cargo +nightly fuzz tmin decode <cesta k artefaktu>`),
   - vypiš minimalizovaný vstup jako bajtové pole (hex) pro regresní test, soubor artefaktu nečti celý,
   - napiš **regresní test**, který na tomto vstupu dekodér vyvolá a očekává chybu (ne panic),
   - oprav dekodér (bounded čtení, kontrola mezí), test musí projít,
   - pokud jde o bezpečnostní chybu, zapiš jednu řádku do `STATUS.md`.
4. Výstup uživateli: nález / bez nálezu, co se opravilo, název nového testu.
