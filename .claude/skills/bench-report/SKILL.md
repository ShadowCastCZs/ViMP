---
name: bench-report
description: Spustí zátěžový simulátor sixm-sim pro 2/10/32/64 klientů a vypíše jen kompaktní tabulku p95/p99 a B/s proti rozpočtům.
model: haiku
---

# bench-report

1. Ověř, že existuje `sixm-sim`. Pokud ne, napiš to a skonči (nic nevymýšlej).
2. Sestav profil `perf` (release s `dev-insecure` se záměrně nepřeloží):
   ```
   cargo build -q --profile perf -p sixm-server -p sixm-sim --features sixm-server/dev-insecure
   ```
   Potřebné env: `SIXM_CERT`, `SIXM_KEY` (chybí-li `dev-certs/`, vytvoř je `sixm-sim devcert`), `SIXM_DEV_TOKEN` (min. 16 tisknutelných znaků, stejný pro server i simulátor). Volitelně `SIXM_BENCH_AREA=1000` (rozmístění a pohyb entit; bez něj stojí všichni v jednom bodě = nejhorší případ AOI) a `SIXM_AOI_RADIUS`.
3. Pro každé N z 2, 10, 32, 64 (Bash):
   ```
   SIXM_RUN_SECONDS=16 ./target/perf/sixm-server > bench-results/server-$N.log 2>&1 &
   sleep 2; SIXM_SIM_SECONDS=20 ./target/perf/sixm-sim clients $N > bench-results/sim-$N.log 2>&1; wait
   grep -h '^METRICS' bench-results/server-$N.log
   ```
   Server musí skončit dřív než klienti, aby čísla byla pod zátěží (`sessions=N`). Logy jsou v `bench-results/` (složka je pro Read zakázaná, nečti ji; ber jen řádek `METRICS` přes `grep`).
4. Řádek `METRICS key=value` zpracuj krátkým skriptem a **vypiš jen tuto tabulku** (tick z `tick_mean_us/tick_p95_us/tick_p99_us`, down z `down_wire_bps_mean` a `down_wire_bps_max`, up z `up_wire_bps_max`, ztráty z `loss_pct`; B/s jsou UDP včetně režie QUIC, 1 KB = 1000 B):

| Klienti | tick avg | tick p95 | tick p99 | rozpočet | B/s down na klienta | B/s up na klienta | packet loss | verdikt |
|---|---|---|---|---|---|---|---|---|

5. Rozpočty vezmi z `ARCHITECTURE.md` §1 (grep na tabulku, nečti celý soubor). Verdikt: v rozpočtu / mimo. Uveď, zda šlo o `SIXM_BENCH_AREA` (a jakou) nebo o nejhorší případ.
6. Pokud existuje předchozí `bench-results/summary.md`, porovnej přes Bash a připiš jednu řádku „zhoršení/zlepšení“. Ulož nové shrnutí tamtéž.

Nevkládej surové logy do konverzace. Max 20 řádků výstupu.
