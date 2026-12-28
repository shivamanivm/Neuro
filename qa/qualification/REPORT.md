# Neuro qualification on Windows

28 December 2026 ? main ? starting commit 89a326fc9453de9b6e1a5ba1d32c918a9015fb4a

**Incomplete. No Skydive parity result.** The application was built locally in debug mode with the frontend embedded. The installed release was left unchanged. The requested checkout supersedes paths in older handoff notes.

## What was demonstrated

| Check | Result | Evidence and scope |
|---|---:|---|
| Typed file tasks in the Windows app | 10/10 | [desktop.json](desktop.json). UI Automation entered commands in the Tauri mascot. File and folder copy, move, rename, compression, extraction and folder creation were checked against the filesystem. The battery command has a receipt only and is separate. |
| Local production engine | 7/8 to 8/8 | [before](before.json) and [after](after.json). Same fixed inputs and independent checks. Folder copying previously fell through to a missing AI model. An existing destination must survive and the operation must be rejected. |
| Integrity regression | 6 passed | [Fixtures](../../tests/qualification_integrity.rs). The first three checks reproduced two baseline failures. Subsequent checks cover planning without writes, folder recursion, added content and safe undo. |
| Rust tests | 1,173 passed, 1 failed, 30 ignored | [81 target records](regression.json), after rechecks. Two additional Rust doctests passed. Five independent Python observer tests passed. The ignored perception test was run separately. |
| Frozen seed benchmark | 90/93 | [Score](seed.json) and [raw trial evidence](seed-evidence.zip). All three WIN-006 trials lacked a second display. The benchmark mixes headless browser fixtures with simulated and component observations. Its web fixture never contacted a real recipient. |
| Local inference | Five probe types passed | [Holo2-4B](model.json). One summary, OCR and three visual grounding targets on synthetic inputs. Model loading took 9.154 s. Warm text median was 406 ms. Peak reported GPU usage was 3,366 MiB. No remaining model processes observed after unload. |
| Live hardware | Three passed, three blocked | [Live results](live.json). Native capture, UI Automation and cancellation ran. NVIDIA was not opted in. The full voice corpus and a verified release build were unavailable. |

The remaining Rust failure is independent_dual_cursor_and_structured_heavy_planner at [optimization_upgrades.rs line 168](../../tests/optimization_upgrades.rs#L168). It requires pause_on_mouse_move to default to false. [V6 line 179](../../tests/v6_core_invariants.rs#L179) requires true. The implementation keeps true to yield to manual input. Both assertions remain intact. The legacy test stops at its first assertion, leaving its later checks unresolved.

## Performance and voice

| Workload | N | Median ms | P95 ms | P99 ms |
|---|---:|---:|---:|---:|
| Cold CLI file commands before | 8 | 1,508 | 3,641 | 3,641 |
| Cold CLI file commands after | 8 | 1,203.0 | 4,032 | 4,032 |
| UI submit to completion receipt, file tasks | 10 | 286.5 | 624 | 624 |
| [Window observation before](perception-before.json) | 12 | 83.85 | 117.46 | 117.46 |
| [Window observation after](perception-after.json) | 12 | 85.97 | 116.10 | 116.10 |
| [Synthetic Whisper transcription](voice.json) | 3 | 1,089 | 2,786 | 2,786 |

For small samples the nearest-rank P95 and P99 both equal the maximum. The screen observation median increased slightly. The CLI runs include process startup. Background compilation and varying laptop load limit interpretation. Peak sampled CLI memory was 29.86 MiB before and 27.62 MiB after. The highest desktop host working set observed was 52.54 MiB excluding child processes. Task duration excludes app setup and independent file checks. No claim about sustained battery, full process memory, network traffic, cloud latency or frame rate follows from these measurements.

The local small Whisper model repeated the same three-word English TTS clip three times. After stripping case and punctuation, zero edits in nine reference words gives 0% WER for this clip only. No negative audio, live speaker, duplex overlap or endpoint timestamps were available. False acceptance rate, live WER, human interruption latency, echo suppression and speech-to-action latency remain unknown.

## Architecture, privacy and recovery

The React assistant sends typed commands through Tauri to the Rust router. Local file actions use ActionDispatcher and FileAccess checks. Path planning performs no writes. Copy and ZIP output are staged in the destination directory and published without overwriting. A folder copy verifies a digest of relative paths, types and contents. Undo refuses unverifiable copies and changed content. Legacy copies without digests require manual recovery. Multi-entry extraction is staged per file and can leave earlier verified files in place after a later error. Folder copying verifies file contents, not NTFS ACLs or alternate streams. Directory hashing adds I/O for large trees.

The desktop agent checks model eligibility against RAM before attempting local inference. Install and download tasks can use structured planning. External commits are held for a separate approval. Desktop and browser policy checks, duplicate prevention, refusal of premature completion and redacted diagnostics were tested with controlled inputs. A model's proposal alone cannot authorize a commit. Opt-in trace files now receive incremental atomic snapshots. Trace output can still contain task details and should remain in private local storage. No real purchase, login, message send or approval of an external consequential action was tested.

The compact mascot keeps the text field visible during editing, preserves rejected input, supports keyboard voice activation, and exposes docking, pause, stop and quit in the optional panel. Window layout, assistive input, speech corrections under real noise and manual takeover still require human validation. Visual cursor rendering does not create an independent OS cursor.

## Coverage and comparison

[Initial findings](AUDIT.md) and the [matrix](matrix.csv) inventory 693 entries across all 20 categories, including A through J and three comparison claims. Eight entries have narrowly scoped real Windows evidence, eight have simulation evidence, six are externally blocked and 671 are provisional partial entries based on related infrastructure. This is not 693 implemented features or executable tests. The partial entries require individual source review and test oracles. [Workflow cases](workflows.csv) preserve the original instructions and list missing evidence. None of A through J was verified end to end.

[OpenAI's Skydive report](https://openai.com/index/meet-skydive/) describes 17x and 26x faster reaction versus earlier ChatGPT computer use with the same model and around 2 versus 11 minutes on OSWorld 2.1. Neuro has no matched screen-to-click or OSWorld 2.1 run. Local screen capture, fixture latency and isolated model inference measure different work.

## Reproduction

Use Windows with the MSVC Rust toolchain, WebView2, Node, npm, Python 3.12 and psutil. Run from the repository root. The existing benchmark tests write tracked QA output files, so preserve earlier results before running. Run only one model or desktop campaign at a time. The desktop runner requires NeuroNest to be closed. Each file trial uses a disposable profile with only the test directory approved. The synthetic voice fixture requires the managed whisper.cpp binary and small model.

```powershell
npm.cmd --prefix frontend ci --no-audit
npm.cmd --prefix frontend run build
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
cargo build --locked --workspace --features tauri/custom-protocol -j 5
python qa/qualification/run.py target/debug/neuro_e2e_cli.exe qa/qualification/after.json
python qa/qualification/desktop.py
python -m unittest discover -s qa/v6_real_apps
python qa/qualification/regress.py --jobs 1
cargo test --locked --workspace --doc
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/skydive-perception-fixture.ps1 -Report qa/qualification/perception-after.json
$local=Join-Path $env:LOCALAPPDATA 'NeuroNest'
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/skydive-whisper-fixture.ps1 -Server "$local/runtime/whisper-cpp/Release/whisper-server.exe" -Model "$local/models/ggml-small-q5_1.bin" -Report "$env:TEMP/neuro-voice/voice.json"
```

Run target/debug/neuronest.exe for the tested development build. To package an installer locally, run npm.cmd ci at the root followed by npm.cmd run desktop:build. Inspect the generated installer under target/release/bundle before installing. Release packaging and installation were not verified here.
