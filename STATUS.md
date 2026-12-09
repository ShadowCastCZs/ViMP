# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 9. 12. 2026

- **Milník:** M0–M2 (Úloha 1, kroky 1–3 hotové)
- **Dříve:** dokumenty v0.4, prostředí agenta, git (GitHub ShadowCastCZs/ViMP, SHA-256), ADR-0001/0002; krok 1 = workspace, lints, CI, `sixm-proto`; krok 2 = `EntityRegistry`, session (omezená fronta, rate limit, handshake timeout, limit rozpracovaných handshaků), centrální validace, tick loop.
- **Krok 3:**
  - protokol v2: `Hello.auth_token`, `Welcome`, `Disconnect` (+ `DisconnectCode`), verze se čte před plným dekódováním (starý klient dostane slušné odmítnutí)
  - `auth`: `DenyAll` výchozí; test token jen s featurou `dev-insecure`, v release buildu `compile_error!` (hlídá i CI)
  - `net`: QUIC (`quinn` + rustls/ring, TLS 1.3, ALPN `sixm`, bez 0-RTT, retry token pro každé spojení, 1 obousměrný stream), tick vlákno vlastní `Server`, všechny fronty omezené, limit spojení, rate limit na spojení, timeout zápisu
  - `sixm-client` (pinnutý certifikát, handshake), `sixm-sim` (`devcert`, `clients N`)
- **Testy:** 82 s `--all-features` (9 end-to-end přes QUIC: 4 klienti, špatný token, špatná verze, rozbité rámování, nesmyslné zprávy, záplava datagramů, tichý klient, vypnutí serveru, cizí certifikát)
- **Ověřeno naživo (debug):** 10 klientů OK; 40 současně → 29 OK, 11 `Overloaded` (limit 16 rozpracovaných handshaků); špatný token → `AuthFailed`
- **Rozděláno:** –
- **Blokátory:** –
- **Další krok:** Úloha 1, krok 4 (snapshot zprávy, klientský interpolation buffer); spike transportu
- **Poslední naměřené hodnoty (debug, živý server, 40 klientů):** tick p95 31 µs / p99 64 µs / max 209 µs, 0 přetečení; handshake 10 klientů p50 36 ms (včetně retry). B/s: zatím ne (krok 5)
