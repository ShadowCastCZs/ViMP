# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 9. 12. 2026

- **Milník:** M0 (Úloha 1, krok 1 hotový)
- **Hotovo:** plánovací dokumenty v0.4, prostředí agenta, git (GitHub ShadowCastCZs/ViMP, SHA-256), ADR-0001 a ADR-0002 přijaty.
- **Krok 1:**
  - workspace (Rust 1.91.1, edice 2024), lints (`unsafe_code` forbid, zákaz `unwrap`/`expect`/`panic`/indexování), `deny.toml`, CI (`.github/workflows/ci.yml`)
  - `sixm-proto`: rámec `msg_type` + postcard, limity kanálů (datagram 1100 B, stream 4096 B 🧪) a zpráv, `BoundedVec`/`BoundedString`, `StreamBuffer` s pevnou kapacitou, kontrola kanálu a směru, `PROTOCOL_VERSION = 1`, zpráva `Hello`; 23 testů včetně negativních a deterministického pre-fuzzu
  - `sixm-server`: konfigurace z env (výchozí 127.0.0.1:7777, mimo loopback odmítne), tracing, metriky `LatencyWindow` (p95/p99) a `ByteRate`
- **Rozděláno:** –
- **Blokátory:** –
- **Ověřit:** první běh CI na GitHubu (repozitář je SHA-256, `actions/checkout` to nemusí zvládnout)
- **Další krok:** Úloha 1, krok 2 (tick loop, entity registry, centrální validace); spike transportu
- **Poslední naměřené hodnoty (tick p95/p99, B/s):** – (tick loop zatím neexistuje)
