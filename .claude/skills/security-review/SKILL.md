---
name: security-review
description: Bezpečnostní review jen změn (git diff) v 6M proti požadavkům P0/P1/P2 ze SECURITY.md, výstup tabulkou nálezů.
model: opus
allowed-tools: Read, Grep, Glob, Bash(git diff:*), Bash(git log:*), Bash(git show:*), Bash(git status:*)
---

# security-review

Zkoumej **pouze změny** (`git diff` proti poslednímu commitu nebo hlavní větvi), ne celý repozitář. Z `SECURITY.md` načti jen sekce, kterých se diff týká.

## Co hledat
- Důvěra klientovi: klient posílá výsledek místo požadavku, stav se mění mimo centrální validaci.
- Chybějící limit velikosti nebo alokace podle hodnoty od klienta.
- `unwrap`/`expect`/indexování/přetečení na vnějších datech, `unsafe`.
- Neomezené fronty, chybějící backpressure, blokování tick loopu.
- Chybějící rate limit, replay ochrana, kontrola pořadí.
- Kontrola oprávnění u privilegovaných akcí, role měnitelná klientem.
- Tajemství v kódu nebo logu. Citlivá data v logu.
- Cesty `dev-insecure` dostupné v release buildu. Zkratky bez záznamu v `TODO.md`.
- Nová závislost (`unsafe`, síť, kryptografie) bez zápisu do `ROADMAP › Rozhodnutí`.
- Chybějící negativní test nebo regresní test u opravené chyby.

## Výstup
Tabulka (bez kódu):

| Soubor:řádek | Závažnost | Problém | Návrh |
|---|---|---|---|

Závažnost: **blokuje** / vysoká / střední / nízká. „Blokuje“ = porušuje P0. Pokud nic nenajdeš, napiš „bez nálezů“ a jednou větou, co jsi zkontroloval. Nemodifikuj soubory.
