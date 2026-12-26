# Capabilities

## Operator commands

`estafette network create` writes the configuration file and the owner key file and prints no invitation: an invitation names a host, and a new network has none; one line on standard error says so. `network show-invitation` prints the invitation once the network's file names a host. `network prepare-host` makes a host's key and certificate where the owner's key is and prints one secret line that `estafette run-prepared-host` starts from. — measured, 2026-12-26, by `estafette help network` of the released 0.2.0 and by the trial host of that day; decided 2026-12-24, see docs/architecture_log.md.

## Release 0.2.0

Version 0.2.0 is the tag `v0.2.0` on d067f1f5, whose code is 855c687a. At 855c687a the heavy gate exits 0 on the owner's Mac (macOS 15.3.1, toolchain 1.99.1), 1960 passed, 0 failed, 3 ignored fixtures, audit exit 0, and GitHub's run 51915025012 of the whole gate succeeds on Linux. — measured, 2026-12-26.

The install line of the front page puts both programs of 0.2.0 into place on a Mac with nothing set. The guide's Dockerfile builds as printed, for `root` and for `dev`, and holds both programs and the enabled plugin of 0.2.0; a Claude Code session in it connects the plugin's server by itself, and a message to its member stands on its screen once. In that session a stand-in for the model made the tool calls. An image of the host stands at `ghcr.io/the-agents-of-anarchy/estafette-host`; a pull without a login is refused on that day. — measured, 2026-12-26, from the published release.

A session on 0.2.0 and a session on 0.1.0, both members of one live network on one machine, each receive the other's message on the screen. — measured, 2026-12-26.

## Acceptance

Every claim of this section holds at commit fbad7d888474636720729d3af8bb359b51467be8, dated 2026-12-06, but for the last paragraph, which names its own version. No run of the two lab targets stands on record for 0.2.0. Its code (`core`, `bridges`, `vendor`, the manifests, `Cargo.lock`, the `just` recipes, `rust-toolchain.toml`, `.cargo`, `.claude/skills`) is byte-equal to b8c5b62d and to 71be33f9 by `git diff --quiet`. — measured, 2026-12-06.

At fbad7d88, `just check` exits 0 and `just records` exits 0 on the owner's Mac (macOS 15.3.1, Darwin 24.3.0, toolchain 1.99.1): the light gate, then the heavy gate from 12:34:43 to 12:51:32 +0200, test exit 0 and audit exit 0, 37 `test result:` lines summing to 1476 passed, 0 failed, 3 ignored fixtures, worktree clean. — measured, 2026-12-06, evidence `target/heavy-evidence/20261206T103443Z-fbad7d888474.txt`.

Each of the 28 tests of spec 3.15 (spec:1029-1056) passes. The lab run is `just gate::acceptance` at checkout 71be33f9 on the owner's Mac with two Hetzner cpx22 servers, host B at nbg1 and host A at sin, from 11:48:02 to 12:26:45 +0200, exit 0: core target `acceptance_lab` 218 passed, 0 failed, 3 ignored fixtures; core target `acceptance_one_machine` 159 passed, 0 failed, 3 ignored; bridge target `acceptance_lab` 14 passed, 0 failed; the servers torn down after it. `acceptance_one_machine` also runs in the heavy gate, with the in-process tests of `core/src`. — measured, 2026-12-06, by the final lab runner and the heavy gate.

| spec 3.15 test | proving tests, all passed | how it ran |
|---|---|---|
| 1 | `spec_3_15_test_1_a_message_to_a_member_whose_inbox_socket_has_a_client_is_delivered_attached_as_one_frame` and its one-machine twin | lab run: `acceptance_lab` and `acceptance_one_machine` |
| 2 | `spec_3_15_test_2_a_message_to_a_member_with_no_inbox_client_is_delivered_unattached_and_its_inbox_tool_returns_it`; `core/src/mcp.rs:2548` | lab run: `acceptance_lab`; heavy gate |
| 3 | `spec_3_15_test_3_two_machines_with_no_direct_path_deliver_through_a_relay_as_one_frame_attached` | lab run: `acceptance_lab`, two servers |
| 4 | `spec_3_15_test_4_*` (two in `acceptance_lab`, four in `acceptance_one_machine`); `core/src/node/lifecycle.rs:772`, `:801` | lab run; heavy gate |
| 5 | `spec_3_15_test_5_a_killed_member_is_unreachable_at_its_peer_within_one_neighbor_down_and_one_probe_timeout` in both targets; `core/src/node/presence.rs:3428` | lab run; heavy gate |
| 6 | `spec_3_15_test_6_two_processes_init_one_card_within_100_ms_and_exactly_one_claims_it`; `core/src/mcp.rs:2491` | `acceptance_one_machine` in the lab run and the heavy gate |
| 7 | `spec_3_15_test_7_*` in both targets; `core/src/node/presence.rs:2198` | lab run; heavy gate |
| 8 | `spec_3_15_test_8_a_message_from_a_card_whose_presence_was_not_seen_is_accepted_and_lists_its_sender_online`; `core/src/node/presence.rs:1815` | lab run: `acceptance_lab`; heavy gate |
| 9 | `spec_3_15_test_9_a_message_with_a_wrong_mac_is_dropped_with_no_response`; `core/src/net/direct.rs:1741`, `core/src/payload.rs:1240` | `acceptance_one_machine` in the lab run and the heavy gate |
| 10 | `spec_3_15_test_10_a_gossip_payload_whose_signature_does_not_verify_against_its_card_is_dropped`; `core/src/net/gossip.rs:522`, `core/src/payload.rs:820` | `acceptance_one_machine` in the lab run and the heavy gate |
| 11 | `spec_3_15_test_11_an_inbox_client_reconnecting_with_since_3_after_5_frames_receives_frames_4_and_5`; `core/src/inbox/socket.rs:550` | lab run: `acceptance_lab`; heavy gate |
| 12 | `spec_3_15_test_12_the_mcp_tool_list_is_identical_before_and_after_init`; `core/src/mcp.rs:2892` | `acceptance_one_machine` in the lab run and the heavy gate |
| 13 | `spec_3_15_test_13_every_tool_response_contains_you_with_the_current_status_before_and_after_init`; `core/src/mcp.rs:2921` | `acceptance_one_machine` in the lab run and the heavy gate |
| 14 | `spec_3_15_test_14_a_broadcast_to_three_handles_one_unknown_returns_two_delivered_and_one_unknown_handle`; `core/src/node/send.rs:972` | lab run: `acceptance_lab`; heavy gate |
| 15 | `spec_3_15_test_15_show_peers_on_a_machine_with_no_session_lists_the_members_of_the_other_machines`; `core/src/cli/observer.rs:1465`, `core/src/node/presence.rs:3055` | lab run: `acceptance_lab`, members on both servers; heavy gate |
| 16 | `spec_3_15_test_16_a_card_whose_sidecar_has_permissions_0644_fails_init_with_sidecar_invalid`; `core/src/mcp.rs:2222` | `acceptance_one_machine` in the lab run and the heavy gate |
| 17 | two `spec_3_15_test_17_*`; `core/src/wire.rs:727` | lab run: `acceptance_lab`; heavy gate |
| 18 | `spec_3_15_test_18_a_killed_member_restarted_with_its_card_is_delivered_to_within_1_s_of_its_new_presence` and eight more `spec_3_15_test_18` tests; in-process tests in `core/src/net/direct.rs` and `core/src/node/presence.rs` | lab run: both targets; heavy gate |
| 19 | `spec_3_15_test_19_a_member_lists_a_node_whose_only_gossip_neighbor_is_another_member_within_the_observer_wait_of_its_presence`; `core/src/node/presence.rs:2177` | `acceptance_one_machine` in the lab run and the heavy gate |
| 20 | `spec_3_15_test_20_a_replayed_earlier_presence_changes_nothing_and_after_departure_leaves_the_member_gone`; `core/src/node/presence.rs:2253`, `core/src/peers.rs:1152`, `:1237` | lab run: `acceptance_lab`; heavy gate |
| 21 | `spec_3_15_test_21_a_node_with_the_topic_id_but_not_the_secret_gets_no_neighbor_and_no_payload_dialing_or_dialed`; `core/src/net/endpoint.rs:1154`, `core/src/net/gossip.rs:689` | `acceptance_one_machine` in the lab run and the heavy gate |
| 22 | `spec_3_15_test_22_a_host_added_while_members_run_is_in_every_members_configuration_within_1000_ms_of_its_first_record`; `core/src/node/presence.rs:2563` | lab run: `acceptance_lab`, two servers; heavy gate |
| 23 | `spec_3_15_test_23_with_their_home_host_killed_every_member_reaches_every_other_within_60_s_and_none_rebinds_twice` | lab run: `acceptance_lab`, host B at nbg1 killed |
| 24 | `spec_3_15_test_24_three_members_running_180_s_with_no_host_killed_never_rebind`; `core/src/node/rebind.rs:956`, `:2313` | lab run: `acceptance_lab`, two servers; heavy gate |
| 25 | `spec_3_15_test_25_with_one_host_dead_a_member_invited_through_the_live_host_lists_every_present_member_within_the_observer_wait` | lab run: `acceptance_lab`, two servers |
| 26 | `spec_3_15_test_26_a_member_restarted_after_its_configured_host_died_joins_through_its_learned_host` and two in `acceptance_one_machine` | lab run: both targets |
| 27 | seven `spec_3_15_test_27_forged_payloads_on_the_live_network::*`; in-process tests in `core/src/node/presence.rs`, `core/src/payload.rs`, `core/src/net/gossip.rs` | lab run: `acceptance_lab`, two servers; heavy gate |
| 28 | `spec_3_15_test_28_within_2000_ms_of_its_home_relays_death_a_member_lists_only_live_relays` | lab run: `acceptance_lab`, host B's relay at nbg1 killed |

The Claude Code bridge injects one notice per inbox frame into a live Claude Code session: `harness_2_1_319_the_bridge_delivers_one_peer_message_per_inbox_frame_without_a_hold` and `harness_2_1_319_a_body_holding_the_closing_tag_is_delivered_with_the_tag_rewritten_as_a_native_send_is` pass in the bridge's lab target against an interactive session in tmux under the owner's login; the session's debug log holds 2 delivery markers and 0 hold markers, and its transcript 2 peer records from `operator`, one for each of the two frames the tests sent. — measured, 2026-12-06, in the lab run above.

The bridge's doctor passes on a live Claude Code session, version 2.1.358, with the released 0.2.0: in a container of Debian 13 on arm64, where the plugin brings hook and server, on 2026-12-26 at 08:14 UTC, and on the owner's Mac, where a hook of the login's settings starts the bridge, on 2026-12-26 at 10:18 +0200. Run from the session's own shell, it prints `ok` for each of its five checks (`hook installed`, `bridge process runs for this session`, `socket path exists`, `settings let messages in`, `binary process found`), then the `attested permission class` (`unknown` in the container, `prompting` on the Mac) and `dropped frames: 0 (rate limit 0, sender name refused 0, notice not written 0)`; on the Mac its exit status is 0, in the container it was not read. The test `spec_3_12_doctor_passes_every_check_for_a_bridge_beside_a_real_binary_serving_mcp`, a real binary and a real bridge beside a bound socket, passes in the heavy gate of 855c687a. — measured, 2026-12-26.
