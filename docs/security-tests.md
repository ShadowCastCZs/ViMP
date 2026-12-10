# Bezpečnostní testy – mapa na SECURITY.md

**Stav:** Úloha 1, krok 7 (9. 12. 2026). U každého P0 požadavku je test, který ho hlídá. Co chybí, je v posledním sloupci nebo v `TODO.md`.

| Požadavek | Kde se testuje |
|---|---|
| §14 Fuzzing dekodéru (`cargo-fuzz`), v CI | `fuzz/fuzz_targets/decode.rs` (všechny typy zpráv, oba kanály a směry, skládání streamu); CI job `fuzz` 60 s; lokálně 120 s / ~2 mil. vstupů bez pádu |
| §14 Chybné pakety | proto `tests/malformed.rs`: `every_bit_flip_of_every_type_never_panics`, `mutated_frames_never_panic`; `frame.rs`: `rejects_unknown_type`, `random_input_never_panics`; server `tick.rs`: `garbage_flood_disconnects_without_touching_world`; `net.rs`: `garbage_messages_lead_to_protocol_violation` |
| §14 Neúplné pakety | `malformed.rs`: `every_truncation_of_every_type_is_rejected`, `stream_cut_at_any_point_yields_only_complete_frames`; `net.rs`: `hostile_client_does_not_disturb_others` (useknutý `Hello`, ohlášených 4000 B a odpojení) |
| §14 Příliš velké pakety | `malformed.rs`: `oversized_frames_are_rejected_on_both_channels`; `frame.rs`: `rejects_oversized_frames`, `rejects_payload_over_message_limit`, `stream_buffer_rejects_bad_length_prefix`; `net.rs`: `oversized_datagrams_and_datagram_flood_do_not_break_server` |
| §7 Max. velikost, žádná alokace podle hodnoty klienta | `snapshot.rs`: `rejects_too_many_entities` (lživá délka bez alokace); `frame.rs`: `rejects_overlong_string_field`, `stream_buffer_has_fixed_capacity` |
| §7 Ověřený transport, bez 0-RTT, ukončení neplatných spojení | `net.rs`: `client_rejects_untrusted_certificate`, `malformed_framing_closes_only_that_connection`, `silent_client_times_out` |
| §5 Centrální validace: typ, směr, stav, rozsah | `messages_v2.rs`: `server_messages_rejected_from_client`; `frame.rs`: `rejects_wrong_channel_and_direction`, `rejects_invalid_fields_on_decode_and_encode`; `snapshot.rs`: `rejects_non_finite_and_out_of_range_positions`; `tick.rs`: `version_mismatch_disconnects` |
| §5 `SnapshotAck`: stav, rozsah, frekvence, replay | `tick.rs` `snapshot_ack::*`: `ack_before_joining_is_rejected`, `ack_for_unsent_tick_is_a_violation`, `reordered_and_replayed_acks_are_harmless`, `ack_rate_is_limited`, `malformed_acks_are_rejected`; `net.rs`: `client_acks_snapshots_over_quic`; proto `malformed.rs` + fuzz target |
| §5 Frekvence | `tick.rs`: `rate_limit_rejects_burst`, `violations_disconnect_before_rate_limit` |
| §8 Omezené fronty, jeden klient nezastaví tick | `tick.rs`: `inbox_overflow_is_bounded_and_fatal`, `tick_time_with_64_sessions`; `net.rs`: `hostile_client_does_not_disturb_others` (soused dostává snapshoty bez výpadku > 250 ms, 0 přetečení ticku) |
| §8 Limit neověřených spojení, timeouty | `tick.rs`: `pending_handshakes_are_capped`, `handshake_timeout_disconnects_silent_sessions`, `server_full_and_world_full`; retry token v `net.rs` (každé spojení) |
| Brána M2: reconnect a timeout | `memory.rs`: `reconnect_gets_new_session_and_old_entity_despawns`, `client_close_ends_session`; `net.rs`: `vanished_client_is_dropped_and_can_reconnect` (síť zmizí bez QUIC close → idle timeout), `handshake_is_retried_after_timeout`; klient `only_transient_errors_are_retried`, `backoff_doubles_and_is_capped` |
| §8 Jeden klient nezastaví ostatní (SECURITY §1 H4) | `net.rs`: `noisy_clients_cannot_starve_honest_handshake` (hluční klienti při ticku zpracujícím 1 rámec nepřipraví poctivého o handshake; před opravou selhal), `limits_that_could_fill_the_queue_are_refused` |
| `PlayerInput` (protokol v5, SECURITY §1 H3/H10) | proto `input.rs`: rozsahy os a příznaků, prázdný seznam, záporná sekvence, víc než 4 vstupy, lživá délka, kanál/směr, zkrácení, encoder odmítá neplatné; `malformed.rs` (všechny typy); fuzz `decode`; server `tick.rs › player_input`: pořadí, obnova ze zdvojení, staré a přehrané bez trestu, skok sekvence = porušení, stav, rozsahy na drátě, záplava (vlastní rozpočet, omezená fronta), ack + vstup při 30 Hz se nevylučují; `net.rs`: `client_streams_inputs_over_quic` |
| §4 Server authority nad pohybem, H10 (Úloha 3, krok 3) | `tick.rs › player_input`: `movement_matches_the_shared_step` (bitově jako `sixm-movement`), `faster_inputs_do_not_move_faster` (10 vstupů za tick ≠ 10× rychleji), `snapshot_reports_last_processed_input`; `net.rs`: `client_streams_inputs_over_quic` (poslední vstup zpracován, fronta nepřetekla) |
| §6 Skórování v čase, H16 | `session.rs`: `violation_score_decays_one_per_interval`, `idle_time_is_not_banked`; `tick.rs › violation_score`: `rare_mistakes_are_forgiven`, `a_burst_still_disconnects`, `slow_steady_abuse_still_disconnects` |
| Snapshot v6 (kvantizace, Úloha 4) – klient nevěří serveru slepě | proto `snapshot.rs`: kvantizace (NaN, nekonečno, mimo svět), přesná vlastní entita, vlastní entita jen v části 0, origin a offset mimo svět i přetečení `i32`, plná část se vejde do datagramu, encoder odmítne přerostlou část, víc než 128 entit a lživá délka bez alokace; `malformed.rs` (nejhorší varinty); fuzz `decode` (vč. `states()`); server `quant_entity_size_matches_postcard`, `snapshot_parts_carry_everything_within_limits` |
| Snapshot v7 (delty, Úloha 4) – báze jen z vlastní historie, klient skládá fail closed, paměť omezená | proto `snapshot.rs`: `delta_roundtrip_and_lists_need_a_base`, `rejects_bad_base_tick` (stejný, budoucí, příliš starý tick, podtečení), `rejects_out_of_range_moves`, `rejects_too_many_delta_entries` (víc než 128, lživá délka, bajty navíc); klient `interp.rs`: `deltas_apply_to_their_base_and_chain`, `delta_without_its_base_is_never_shown_or_acked`, `inconsistent_delta_fails_closed`, `delta_waits_for_all_parts_of_one_base`, `delta_chain_cannot_grow_state_without_bound`; server `session.rs`: `sent_views_are_bounded_and_follow_acks`, `sent_views_respect_the_entity_budget`, `delta_history_is_capped_and_can_be_disabled`; `server.rs`: `delta_parts_stay_within_limits_in_the_worst_case`, `client_rebuilds_delta_exactly`; `tick.rs` `delta::*`: `deltas_follow_acks_and_fall_back_to_full`, `client_follows_deltas_under_loss_and_churn`; fuzz `snapshot_buffer` |
| Byte budget a priorita (Úloha 4, krok 4) – omezený odchozí provoz, žádné vyhladovění, klient nikdy neukáže starší stav | `server.rs`: `budget_takes_nearest_and_outdated_first`, `removals_and_resends_ignore_the_budget`, `every_entity_is_refreshed_within_a_bound`, `late_acks_do_not_starve_entities`; `tick.rs` `delta::budget_never_shows_older_state_and_converges` (ztráta 20 %, zpožděné a ztracené acky, mutační kontrola: bez opakování selže) |
| §2 Bezpečné výchozí konfigurace, fail closed; §13 žádná tajemství | `config.rs`: `malformed_files_are_rejected_with_line` (neznámý/opakovaný klíč, sekce, neukončený řetězec, tajemství v souboru), `file_values_are_validated_like_env` (loopback, rozsahy), `oversized_file_is_rejected`, `errors_never_echo_file_contents`, `refuses_non_loopback_bind` |
| §8 [P1] Rate limit podle IP, opakovaný handshake | **chybí** – `TODO.md` |
| §3 Dev zkratky nejdou do release | CI: `! cargo check --release … --features dev-insecure`; `config.rs`: `bench_world_needs_dev_insecure`, test tokenu bez featury |
| §9 Autentizace (dev token) | `auth.rs` unit testy; `net.rs`: `wrong_token_is_rejected` |
| §6 Nepřeposílat skrytá data (AOI) | `tick.rs` `aoi::position_change_replicates_only_within_radius` |
| §12 `forbid(unsafe_code)`, žádný `unwrap` na vnějších datech | lints ve workspace (`clippy -D warnings`), `#![forbid(unsafe_code)]` ve všech crates |

## Fuzzing lokálně (Windows)
```powershell
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked
$env:PATH = "<VS>\VC\Tools\MSVC\<verze>\bin\Hostx64\x64;" + $env:PATH   # clang_rt.asan_dynamic-x86_64.dll
cargo +nightly fuzz run decode -- -max_total_time=120
```
Bez DLL AddressSanitizeru na PATH skončí běh kódem `0xc0000135`; `-s none` na MSVC nejde slinkovat.
