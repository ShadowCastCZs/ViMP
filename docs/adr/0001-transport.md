# ADR-0001: Transport
Stav: přijato 2026-12-09, **potvrzeno spikem 2026-12-09** (viz Výsledek spiku)
Datum: 2026-12-09

## Kontext
Server potřebuje dva kanály. Kritické události musí dojít spolehlivě a v pořadí. Časté pohyby se posílají nespolehlivě a zastaralé se zahazují.
Požadavky P0 (`SECURITY.md` §7, §8): šifrování, integrita, ověření spojení a replay ochrana, a to **bez vlastní kryptografie**. Dále limity velikosti, limit neověřených spojení a idle timeout.
Rozpočty (`ARCHITECTURE.md` §1, 🧪): tick 30 Hz, datagram ≤ 1200 B bez IP fragmentace, downstream ≤ 20/50 KB/s, upstream ≤ 5 KB/s na klienta.

## Možnosti
| Možnost | Pro | Proti |
|---|---|---|
| **QUIC přes `quinn` + `rustls`** | TLS 1.3 v protokolu; spolehlivé streamy i nespolehlivé datagramy (RFC 9221); ověření adresy retry tokenem; limity streamů a spojení; zralá a hojně auditovaná knihovna | režie hlaviček a AEAD na každém paketu; datagramy podléhají congestion controlu; nutná správa certifikátu; head-of-line blocking uvnitř jednoho streamu |
| UDP + netcode-styl (`renet` + `renet_netcode`) | nízká režie; herní vzor s šifrovanými connect tokeny (pasuje k auth službě) | menší ekosystém a méně auditů; spolehlivou vrstvu a fragmentaci řeší knihovna s menší historií; ověření adresy jen přes token |
| Vlastní protokol nad UDP | plná kontrola | vlastní kryptografie a replay ochrana, porušuje P0 → **zamítnuto** |
| TCP / WebSocket | jednoduché | head-of-line blocking celého spojení, nevhodné pro pohyb → zamítnuto |

## Rozhodnutí
**QUIC přes `quinn`** (s `rustls`), za vlastním traitem `Transport` v `sixm-server` a `sixm-client`, aby šel vyměnit.
  *Implementováno 2026-12-09 (Úloha 2, krok 2):* server `transport::ServerTransport` (tick vlákno v `runner`, QUIC v `net`, paměťový transport `transport::memory` pro testy), klient `ClientTransport` + `ClientSession<T>` (`RawConnection` = QUIC).
- **Pohyb, vstupy a snapshoty** jdou přes nespolehlivé QUIC datagramy. Zprávu, která se nevejde do `max_datagram_size()`, odesílatel odmítne a nefragmentuje ji.
- **Spolehlivé události** (handshake, chat, interakce, inventář) jdou přes jeden obousměrný stream na relaci, později podle potřeby přes několik streamů podle kategorie.
- **0-RTT je vypnuté** (replay).
- **Ověření adresy:** retry token je zapnutý vždy, nebo nejpozději od limitu neověřených spojení (P1).
- **Limity:** `max_concurrent_bidi/uni_streams` malé, `max_idle_timeout`, limit souběžných handshaků, receive okna podle rozpočtu.
- **Dev certifikát:** self-signed, klient pinuje jeho otisk z konfigurace. Verifier „přijmi cokoli“ se nepoužije ani za `dev-insecure`.

netcode-styl zůstává záložní variantou, pokud spike ukáže, že režie nebo congestion control QUIC datagramů rozpočet nesplní.

## Důsledky
- Nové závislosti `quinn`, `rustls`, crypto backend (`ring` nebo `aws-lc-rs`) a `tokio` (`unsafe`, síť, kryptografie) uživatel schválil 2026-12-09 spolu s tímto ADR. Při přidání je zapsat do `deny.toml`. Jiné síťové nebo krypto závislosti vyžadují nové schválení.
- Užitečná velikost datagramu je menší než 1200 B (QUIC hlavička + AEAD tag). Rozpočet v `ARCHITECTURE.md` §1 se počítá z `max_datagram_size()`, ne z MTU.
- Congestion control může datagramy zdržet nebo zahodit. Replikace s tím musí počítat (byte budget, priority) a neposílat víc, než transport pustí.
- Asynchronní runtime (`tokio`) běží jen v síťových vláknech. Do tick loopu vedou omezené kanály (`ARCHITECTURE.md` §3).
- Klient potřebuje bezpečně doručený otisk certifikátu (zatím konfigurace, později server directory nebo auth služba).

## Ověření
Spike v `sixm-sim` běží na loopbacku a přes userspace UDP proxy se ztrátou a jitterem:
1. RTT p50/p99 a režie bajtů na datagram při 30 Hz × 64 klientů.
2. Doručení datagramů a zotavení streamu při ztrátě 1 %, 5 % a 20 % a jitteru 50 ms.
3. CPU serveru na spojení (handshake a ustálený stav).

Hranice pro přijetí 🧪: režie ≤ 10 % payloadu 1000 B; pevně daná zátěž se vejde do downstream rozpočtu; žádný panic ani neomezený růst paměti.
Přehodnotit, pokud spike hranice nesplní, nebo po M7, když B/s či CPU na spojení překročí rozpočet.

## Výsledek spiku (2026-12-09)
**Nastavení:** profil `perf`, jeden stroj (Windows, loopback), 64 klientů `sixm-sim`, 30 Hz, `SIXM_BENCH_AREA=1000` (entity rozmístěné a v pohybu, AOI 150 m), proxy `sixm-sim proxy` se ztrátou a zpožděním 25 ms + jitter 0–50 ms **v každém směru** (RTT ≈ 100 ms, jitter přehazuje pořadí). Okno 24 s na profil.

| Profil | doručeno datagramů | mezera mezi ticky p50 / p99 / max | RTT p50 / p99 | handshake p50 / p99 | zastavení interpolace při 2 / 3 / **4** / 5 ticích |
|---|---|---|---|---|---|
| loopback přímo | 100 % | 33 / 34 / 34 ms | 1,6 / 14 ms | 0,23 / 1,0 s | 0 / 0 / **0** / 0 % |
| proxy bez zhoršení | 100 % | 31 / 49 / 51 ms | 12 / 27 ms | 0,30 / 1,1 s | 0 / 0 / **0** / 0 % |
| ztráta 1 % | 98,96 % | 32 / 81 / 142 ms | 110 / 133 ms | 0,87 / 2,3 s | 5,0 / 0,05 / **0** / 0 % |
| ztráta 5 % | 94,85 % | 32 / 91 / 203 ms | 111 / 139 ms | 1,07 / 3,6 s | 7,6 / 0,43 / **0,04** / 0 % |
| ztráta 20 % | 80,09 % | 33 / 123 / 253 ms | 112 / 731 ms | 1,50 / 5,4 s (1–3 z 64 nedokončí) | 16,6 / 3,3 / **0,68** / 0,13 % |

**K bodům Ověření:**
1. **RTT a režie:** RTT odpovídá nastavenému zpoždění, QUIC ho přidává jen málo. Režie QUIC je ~20–40 B na datagram včetně ACK rámců (krok 5/6: 64 klientů v jednom bodě 28 503 B/s po drátě proti 27 232 B/s dat při 60 datagramech/s ≈ 21 B, tj. ~4,7 % při ~450 B dat; u 1000 B dat odhadem ~2–4 %) → **hranice ≤ 10 % splněna**. U malých snapshotů (~75 B) je režie relativně velká (+50 %), v absolutních číslech ale malá: 3,4 kB/s down, ~1 kB/s up na klienta (rozpočet 20 / 5 kB/s).
2. **Doručení a zotavení:** doručení sleduje ztrátu (99 / 95 / 80 %), congestion control datagramy navíc nepřiškrtil. Stream (handshake) se zotaví vždy při 1 a 5 %; při 20 % nedokončí 1–3 klienti z 64 handshake do 5 s (timeout klienta i serveru). Tick serveru p99 ≤ 173 µs ve všech profilech, 0 přetečení.
3. **CPU a paměť serveru:** ustálený stav 25–67 ms CPU/s pro 64 klientů (≤ 7 % jednoho jádra; měřeno vzorkováním `TotalProcessorTime`, hrubé), handshake odhadem ≤ ~4 ms CPU na spojení (neizolováno). Paměť při 20 % ztrátě stabilní: 13,1 MB po 12, 27 i 42 s, žádný růst. Panic žádný.

**Závěr:** QUIC přes `quinn` splňuje hranice; záložní netcode-styl **není potřeba**. Zpoždění interpolace **4 ticky (≈ 133 ms při 30 Hz)** se potvrdilo i na skutečných příchodech (≤ 0,04 % zastavení do 5 % ztráty).

**Co spike neověřil:** skutečná síť a omezená šířka pásma (congestion control při úzkém hrdle), víc strojů, Linux server, ztráty v dávkách (burst). Přehodnotit v M7 se zátěžovým testem přes skutečnou síť.

