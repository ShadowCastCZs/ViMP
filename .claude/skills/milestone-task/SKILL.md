---
name: milestone-task
description: Začátek a konec každého tasku v 6M - načte jen aktuální úlohu a stav, na konci projde Definition of done a zapíše STATUS/TODO.
model: haiku
---

# milestone-task

## Začátek
1. Přečti **jen** sekci „Aktuální úloha“ v `ROADMAP.md` (Grep na nadpis, čti rozsah řádků), dále `STATUS.md` a `TODO.md`. Ostatní dokumenty ne, dokud je task nepotřebuje.
2. Řekni jednou větou, **jaký jeden měřitelný výsledek** tento task má.
3. Pokud task zasahuje do sítě, zpráv nebo oprávnění, přečti příslušné P0 body v `SECURITY.md` (jen ty).

## Konec
Spusť a ořež výstup:
```
cargo fmt
cargo clippy -q -- -D warnings 2>&1 | tail -n 40
cargo test -q 2>&1 | tail -n 40
cargo deny check 2>&1 | tail -n 30
cargo audit 2>&1 | tail -n 30
```
Projdi Definition of done v `AGENTS.md` bod po bodu:
- nové zprávy mají limit, validaci a negativní test,
- metriky (tick time, B/s) změřeny a nezhoršené, nebo je zhoršení vysvětleno,
- `STATUS.md` a `TODO.md` aktualizovány (max ~30 řádků, staré sbal).

Pokud kterýkoli bod neprošel, neoznačuj task za hotový. Napiš co a proč.

## Výstup uživateli
Maximálně 3 řádky: co je hotové, co neprošlo, další krok.
