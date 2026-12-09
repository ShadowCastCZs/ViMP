---
name: adr
description: Krátká šablona pro architektonické rozhodnutí (ADR) v 6M - kontext, možnosti, rozhodnutí, důsledky, ověření.
model: sonnet
---

# adr

Vytvoř `docs/adr/NNNN-krátký-název.md` (další číslo zjisti přes `ls docs/adr`). Drž ≤ 60 řádků.

```
# ADR-NNNN: Název
Stav: navrženo | přijato | nahrazeno ADR-XXXX
Datum: YYYY-MM-DD

## Kontext
Jaký problém řešíme a jaká omezení platí (bezpečnost P0, rozpočty z ARCHITECTURE §1).

## Možnosti
| Možnost | Pro | Proti |
|---|---|---|

## Rozhodnutí
Co jsme vybrali a proč. Co jsme zamítli a proč.

## Důsledky
Co to znamená pro kód, bezpečnost a výkon. Co se musí hlídat.

## Ověření
Jak a čím se potvrdí (měření, test). Kdy se rozhodnutí přehodnotí.
```

Poté:
1. Přidej nebo změň jednu řádku v `ROADMAP.md › Rozhodnutí` (stav + odkaz na ADR).
2. Při změně veřejného protokolu nebo bezpečnostního modelu se **nejdřív zeptej uživatele**.

U ADR-001 (transport) a architektury doporuč přepnout na nejsilnější model. Nic neimplementuj, jen rozhodni a zapiš.
