# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 9. 12. 2026

- **Milník:** M0/M1 (Úloha 1, kroky 1–2 hotové)
- **Dříve:** plánovací dokumenty v0.4, prostředí agenta, git (GitHub ShadowCastCZs/ViMP, SHA-256), ADR-0001/0002 přijaty; krok 1 = workspace, lints, CI (zelené, vlastní SHA-256 checkout), `sixm-proto` (rámce, limity, `BoundedVec`/`BoundedString`, `StreamBuffer`, `Hello`), config jen na loopbacku, metriky `LatencyWindow`/`ByteRate`.
- **Krok 2 (`sixm-server`):**
  - `EntityRegistry`: `index + generation`, pevná kapacita, vyčerpaná generace slot vyřadí
  - `Session`: stavy `AwaitingHello → Joining → Active`, `BoundedQueue` (64), token bucket (60/s, burst 30), max. 8 porušení → odpojení, handshake timeout 5 s, max. 16 rozpracovaných handshaků 🧪
  - `validation::validate`: jediná cesta bajty → `Command` (rate limit → hlavička → stav → payload → verze protokolu)
  - `Server`: `connect`/`receive`/`close`/`tick`, max. 8 příkazů na session a tick, změny světa jen v `apply`, úklid odpojených, měření ticku
  - binárka: tick loop s pevnou frekvencí bez dohánění, souhrn po 5 s, `SIXM_RUN_SECONDS`
- **Testy:** 61 (flood, rate limit, přetečení fronty, plný server/svět, nesoulad verze, handshake timeout, limit neověřených spojení)
- **Security review kroku 2:** 1 blokující nález (sloty obsazené klienty bez `Hello`) opraven s regresními testy; drobnosti v TODO
- **Rozděláno:** –
- **Blokátory:** –
- **Další krok:** Úloha 1, krok 3 (transport QUIC, handshake, test token za `dev-insecure`, simulovaní klienti); spike transportu
- **Poslední naměřené hodnoty:** tick s 64 sessions bez herní zátěže, 300 ticků: release p95 0,3 µs / p99 0,3 µs; debug p95 4,6 µs / p99 6 µs; binárka 30 Hz drží (151 ticků za 5 s, 0 přetečení). B/s: – (bez transportu)
