---
name: bench-report
description: Spustí zátěžový simulátor sixm-sim pro 2/10/32/64 klientů a vypíše jen kompaktní tabulku p95/p99 a B/s proti rozpočtům.
model: haiku
---

# bench-report

1. Ověř, že existuje `sixm-sim`. Pokud ne, napiš to a skonči (nic nevymýšlej).
2. Spusť simulaci v release režimu pro 2, 10, 32 a 64 klientů (délka např. 30 s, podle parametrů simulátoru). Surový výstup ulož do `bench-results/` (složka je pro Read zakázaná, nečti ji).
3. Výsledky zpracuj skriptem (např. `jq` nebo krátký Python přes Bash) a **vypiš jen tuto tabulku**:

| Klienti | tick avg | tick p95 | tick p99 | rozpočet | B/s down na klienta | B/s up na klienta | packet loss | verdikt |
|---|---|---|---|---|---|---|---|---|

4. Rozpočty vezmi z `ARCHITECTURE.md` §1 (grep na tabulku, nečti celý soubor). Verdikt: v rozpočtu / mimo.
5. Pokud existuje předchozí `bench-results/summary.md`, porovnej přes Bash a připiš jednu řádku „zhoršení/zlepšení“. Ulož nové shrnutí tamtéž.

Nevkládej surové logy do konverzace. Max 20 řádků výstupu.
