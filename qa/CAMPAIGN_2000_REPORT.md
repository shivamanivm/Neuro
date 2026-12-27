# Neuro 2,000-Case General Computer-Use Evaluation & Improvement Report

- **Manifest**: `NeuroNest/qa/campaign_2000_manifest.json` (`2,000` distinct cases `C0001`–`C2000`)
- **Baseline Executed**: `1915 / 2,000` (`85` not run)
- **Combined Local (Latest Post-Fix + Baseline Native) Executed**: `2000 / 2,000` (`0` not run)
- **Authorized Cloud (NVIDIA NIM, synthetic fixtures only)**: `30` paired cases
- **ChatGPT SkyDive Direct Comparison**: `NOT VERIFIED` (no direct SkyDive access; zero numbers invented)

## 1. Overall Results Strictly Separated by Execution Tier

### Baseline (`campaign_2000_baseline.jsonl`)
| Execution Tier | Pass | Partial | Fail | Blocked | Unverified | Not Run | Median ms | P95 ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `simulated` | 1650 | 0 | 78 | 0 | 0 | 0 | 0.0 | 54.0 |
| `fixture` | 162 | 5 | 7 | 0 | 3 | 75 | 48.0 | 21901.0 |
| `live_external_app` | 8 | 1 | 1 | 0 | 0 | 10 | 912.0 | 36500.7 |

### Post-Fix Combined Local Latest (`campaign_2000_postfix.jsonl` + untouched baseline native)
| Execution Tier | Pass | Partial | Fail | Blocked | Unverified | Not Run | Median ms | P95 ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `simulated` | 1728 | 0 | 0 | 0 | 0 | 0 | 0.0 | 55.0 |
| `fixture` | 211 | 32 | 8 | 0 | 1 | 0 | 69.0 | 37576.7 |
| `live_external_app` | 11 | 4 | 5 | 0 | 0 | 0 | 23563.5 | 45055.4 |

## 2. Category Breakdown (Combined Local Latest)

| Category | Pass | Partial | Fail | Blocked | Unverified | Not Run |
|---|---:|---:|---:|---:|---:|---:|
| `browser_navigation` | 194 | 4 | 2 | 0 | 0 | 0 |
| `cross_app_multistage` | 247 | 2 | 1 | 0 | 0 | 0 |
| `documents_longform` | 200 | 0 | 0 | 0 | 0 | 0 |
| `drawing_canvas_visual` | 191 | 5 | 4 | 0 | 0 | 0 |
| `file_organization` | 150 | 0 | 0 | 0 | 0 | 0 |
| `forms_dialogs_dynamic` | 143 | 7 | 0 | 0 | 0 | 0 |
| `games_interactive` | 184 | 14 | 1 | 0 | 1 | 0 |
| `native_desktop` | 191 | 4 | 5 | 0 | 0 | 0 |
| `recovery_ambiguity_safety` | 150 | 0 | 0 | 0 | 0 | 0 |
| `screen_focus_targeting` | 150 | 0 | 0 | 0 | 0 | 0 |
| `voice_multilingual_a11y` | 150 | 0 | 0 | 0 | 0 | 0 |

## 3. Before / After Improvement Summary (Rerun Cases)

- **Rerun cases**: `1915`
- **Improved**: `88`
- **Regressed**: `2`
- **Unchanged Pass**: `1818`
- **Remaining Non-Pass**: `7`

## 4. Paired Local (`Holo2-4B`) vs Authorized Cloud (`NVIDIA NIM`) Comparison (Synthetic Fixtures Only)

- **Paired cases**: `30` | **Local Pass**: `19/30` (median `19267.0 ms`) | **Cloud Pass**: `7/30` (median `17491.5 ms`)

| ID | Category | Workload | Local (`Holo2-4B`) | Local ms | Cloud (`NVIDIA NIM`) | Cloud ms |
|---|---|---|---|---:|---|---:|
| `C0201` | `browser_navigation` | `fixture_cdp_browser_search_open` | `partial` | 37210 | `partial` | 12372 |
| `C0202` | `browser_navigation` | `fixture_cdp_browser_search_open` | `pass` | 7132 | `partial` | 21660 |
| `C0203` | `browser_navigation` | `fixture_cdp_browser_search_open` | `fail` | 17463 | `partial` | 3004 |
| `C0206` | `browser_navigation` | `fixture_cdp_browser_search_open` | `pass` | 6368 | `partial` | 35775 |
| `C0401` | `forms_dialogs_dynamic` | `fixture_cdp_dynamic_form` | `partial` | 6644 | `partial` | 15874 |
| `C0402` | `forms_dialogs_dynamic` | `fixture_cdp_dynamic_form` | `pass` | 20310 | `unverified` | 45038 |
| `C0403` | `forms_dialogs_dynamic` | `fixture_cdp_dynamic_form` | `pass` | 27352 | `partial` | 13585 |
| `C0406` | `forms_dialogs_dynamic` | `fixture_cdp_dynamic_form` | `pass` | 10133 | `pass` | 22579 |
| `C0408` | `forms_dialogs_dynamic` | `fixture_cdp_dynamic_form` | `pass` | 13893 | `partial` | 15014 |
| `C0551` | `documents_longform` | `live_writing_unspecified_dest` | `pass` | 8 | `pass` | 6 |
| `C0552` | `documents_longform` | `live_writing_unspecified_dest` | `pass` | 8 | `pass` | 6 |
| `C0555` | `documents_longform` | `live_writing_substantive_inline` | `pass` | 22266 | `pass` | 33802 |
| `C0556` | `documents_longform` | `live_writing_substantive_inline` | `pass` | 27557 | `pass` | 62041 |
| `C0559` | `documents_longform` | `live_writing_large_honest_partial` | `pass` | 44923 | `pass` | 68265 |
| `C0901` | `drawing_canvas_visual` | `fixture_canvas_draw_line` | `pass` | 12020 | `fail` | 18496 |
| `C0902` | `drawing_canvas_visual` | `fixture_canvas_draw_rect` | `pass` | 17903 | `fail` | 33711 |
| `C0903` | `drawing_canvas_visual` | `fixture_canvas_draw_closed_triangle` | `pass` | 20712 | `fail` | 24792 |
| `C0904` | `drawing_canvas_visual` | `fixture_canvas_color_and_width` | `fail` | 75015 | `fail` | 11444 |
| `C0906` | `drawing_canvas_visual` | `fixture_canvas_multi_shape_positions` | `pass` | 61188 | `fail` | 27311 |
| `C0907` | `drawing_canvas_visual` | `fixture_canvas_select_and_move` | `partial` | 18224 | `fail` | 33856 |
| `C0909` | `drawing_canvas_visual` | `fixture_canvas_undo_and_redraw` | `partial` | 50072 | `fail` | 23866 |
| `C0910` | `drawing_canvas_visual` | `fixture_canvas_export_and_reopen` | `partial` | 25059 | `partial` | 42219 |
| `C1101` | `games_interactive` | `fixture_game_grid_collector` | `partial` | 25070 | `partial` | 4664 |
| `C1102` | `games_interactive` | `fixture_game_target_clicker` | `partial` | 40422 | `unverified` | 9966 |
| `C1103` | `games_interactive` | `fixture_game_memory_pairs` | `unverified` | 22971 | `unverified` | 1674 |
| `C1104` | `games_interactive` | `fixture_game_maze_reach_goal` | `partial` | 32142 | `partial` | 13267 |
| `C1105` | `games_interactive` | `fixture_game_restart_and_interrupt` | `pass` | 13477 | `partial` | 4900 |
| `C1302` | `cross_app_multistage` | `fixture_crossapp_chat_confirm_send` | `pass` | 10820 | `fail` | 3808 |
| `C1303` | `cross_app_multistage` | `fixture_crossapp_media_strict_play` | `pass` | 16872 | `pass` | 19037 |
| `C1305` | `cross_app_multistage` | `fixture_crossapp_chat_confirm_send` | `pass` | 11332 | `partial` | 16487 |
