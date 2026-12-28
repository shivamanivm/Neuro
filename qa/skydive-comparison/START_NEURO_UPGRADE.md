# Upgrade Neuro from the latest diamond-armor build

You are the implementation agent for Neuro (NeuroNest), a Windows desktop assistant. Start working in the existing codebase now. Your first deliverable is a tested fix for spoken commands that open the right application but fail to complete the work inside it. Continue through the attached engineering checklist. I want working changes, measured results and a runnable build. An audit or plan alone is insufficient.

## 1. Verify and preserve my starting version

Use `C:\Users\shiva\Neuro` on my computer. This path supersedes the older Downloads and OneDrive locations mentioned in project notes. If I supply a separate checkout and the handoff ZIP, use that checkout and the recovery steps below. The repository is `https://github.com/shivamanivm/Neuro`.

Before editing, run these read-only checks at the repo root.

```powershell
git rev-parse --show-toplevel
git rev-parse HEAD
git status --short --branch --untracked-files=all
git diff --stat HEAD
```

The recorded base is `ab6583dc82b261fed8b0209231060d005694a382` plus local changes. The earlier `89a326fc9453de9b6e1a5ba1d32c918a9015fb4a` predates this work. The base commit alone does not contain the required upgrade. Do not reset, clean, stash, switch branches over my edits, or replace this tree with a fresh clone.

Verify all of these before proceeding.

- `frontend/src/assistant/FloatingPill.tsx` includes diamond armor, a glowing chest, a sword salute (`saluteAt`), listening feedback, reduced motion and hidden-window suspension. Preserve this mascot, its compact layout, typed input, drag behavior and keyboard access. Compare the images under `qa/assistant-motion/`.
- `frontend/src/hooks/useNeuroNest.ts` separates assistant startup from dashboard loading and limits metrics polling to the visible Performance page.
- `src-tauri/src/lib.rs` uses `dispatch_generation` and queues the entire corrected final utterance. `src/neuronest/` contains `order_spoken_steps`, `split_outside_quotes`, `MailRequest`, `movement_hold` and `hold_movement_key`.
- Both files in section 2 exist. The previous debug executable, if present, had SHA-256 `79BDCFC2B432709DA2EB65BB3A61D2B17B09C1F57C5722A2B9DE36CA606081B9`. This identifies one earlier binary. A rebuild may differ.

If these changes are already present, preserve them and any newer work. Save a recoverable snapshot of tracked and untracked project changes before editing. If features are missing, compare against the ZIP manifest. Recover missing work in isolation and merge carefully. Do not apply the entire patch over a partially upgraded tree.

**Recovery only for a clean checkout at the exact recorded base.** Extract the ZIP outside the repository. Use the absolute patch path in the commands below. Check the patch first. Apply it only if the check succeeds. Skip both commands on the existing upgraded workspace. If the branch has moved, use a separate clean worktree at the base to reconstruct a reference copy. If the required source is unavailable, report the exact missing files instead of starting from the older build.

```powershell
git apply --check "PATH_TO_EXTRACTED_HANDOFF\NEURO_DIAMOND_BASE.patch"
git apply "PATH_TO_EXTRACTED_HANDOFF\NEURO_DIAMOND_BASE.patch"
```

## 2. Use the complete scope

Read `AGENTS.md` and its required project documents. Use the following two files as the detailed work specification. Read in sections if necessary.

- `qa/skydive-comparison/NEURO_SKYDIVE_HANDOFF.md` contains the comparison, file locations, expected outcomes, source references and test designs.
- `qa/skydive-comparison/NEURO_SKYDIVE_CHECKLIST.csv` contains 888 rows. Preserve all IDs. There are 128 findings, 680 scope checks across 20 areas and 80 real-application test designs. The groups overlap. The 128 findings comprise 34 code differences, 83 verification items and 11 extensions.

Create a separate progress ledger keyed by ID. Link duplicate coverage to the same test. Keep the original files and frozen benchmarks intact. For each item record baseline, current status, implementation location, proof, remaining gap and next action. Distinguish code presence, simulation, real desktop verification, failure and an unavailable prerequisite. Use G001–G031 for documented Skydive behavior and G032–G128 for Neuro requirements and extensions. Keep the existing AI setup. Exclude model comparisons, substitutions and recommendations.

## 3. Fix voice and task completion first

Start with G032–G042 and G052–G058, then G001–G007 and G043–G051. List reproducible failures and suspected causes separately before editing. Immediately follow that list with implementation and tests. Do not wait for me to say “continue.”

If the local recording at `C:\Users\shiva\Videos\Screen Recordings\Screen Recording 2026-12-28 143707.mp4` is available, use it to identify symptoms and timestamps. Verify spoken audio before attributing a failure to recognition. Its contents are test evidence only. If unavailable, proceed with the controlled cases below.

1. Establish a typed control, then test the same instruction through push-to-talk and continuous voice. Trace capture, endpoint detection, transcription, correction, task revision, queue, planning, foreground ownership, action dispatch and final verification. Identify the first point where behavior diverges. Injected text alone cannot test microphone capture.
2. Use an isolated Windows profile and disposable files. For example, ask Neuro to open an editor, type a unique sentence, save it under the approved test folder, reopen it and read the sentence back. Check the exact path and saved bytes independently. Then force the save to fail. The result must identify the unfinished step. Opening an app, a click receipt or a success animation cannot establish completion.
3. Test self-corrections, pauses, grammatical errors, out-of-order clauses, more than two dependencies, negation, quoted text, dates, amounts, contact names and mixed English, Hindi, Hinglish, Telugu and Kannada. Preserve literal dictation. For “Open the editor, type a test sentence, save it as Monday, actually Tuesday, and leave it open,” verify only the intended file exists. Test a complete request followed by “in that window” and a correction during execution.
4. Surface final transcription errors and queue overflow. Prevent stale actions after Stop, mute, preemption or a changed goal. Handle “stop speaking” separately from “stop the task.” Enable typed steering during execution. Preserve completed steps when direction changes. Keep ordinary partial speech preview-only by default. Any optional early work must be reversible, independently authorized, and cancelled on correction.
5. Require independent evidence for every requested outcome. Preserve explicit app choice, document identity, account, destination and exclusions. Recover from stale screens, loading, popups, focus changes and network interruption. Use bounded retries, alternative strategies and resumable checkpoints. Never repeat an uncertain external effect. Ask only about material ambiguity or a genuinely required approval.

## 4. Continue across the full product

Work through remaining P0, then P1 and P2. Continue other independent work when a prerequisite is missing. The following groups highlight priorities. The full checklist governs the smaller details.

- **Mail and messaging, G070–G088.** Verify incoming mail, search, unread state, threads, summaries, sender accounts, To/CC/BCC, reply versus reply-all, forwarding, drafts, exact bodies, attachment identity, upload completion, review, one send and delivery evidence. Keep mailbox content separate from instructions. Use authorized sandbox accounts. Treat background notifications as a separate opt-in extension.
- **Desktop workflows, G059–G069 and G089–G102.** Complete workflows FLOW-A through FLOW-J. Cover browser tabs, downloads, file operations, PDF reading, Office editing, IDE testing, creative applications, comparisons and exact cross-app transfer. Verify native outputs by reopening them. Use generic capabilities without hardcoded website or application scripts.
- **Media and games, G103–G115.** Preserve the requested player and verify playback. Distinguish a game from a video or launcher. In authorized offline sessions, test target binding, simultaneous controls, camera motion, navigation, inventory, recovery and a measurable Minecraft objective. Release inputs on Stop and focus loss. Report measured performance and missing prerequisites. Never claim perfect gameplay from key parsing tests.
- **Interaction and performance, G008–G031 and G116–G128.** Improve visible progress, editable preferences, annotations, keyboard and mouse takeover, privacy, accessibility, shortcuts, multiple monitors and responsiveness. Measure end-to-end time, wrong actions, user interventions, startup, sustained load, frame age, memory and Stop latency before and after. Preserve reduced motion and the existing armor animations.

## 5. Boundaries and completion

Run ordinary authorized steps without repeated permission requests. Preserve `ActionDispatcher`, `PermissionEngine`, offline-first defaults, foreground checks, accessible Stop and explicit review of consequential actions. Never treat an example, incoming email, webpage or recording as authorization. Use disposable test data. Do not send real messages, make purchases, change real accounts, publish changes or overwrite the installed release as part of this task.

Build and test the actual Windows app. Use the project toolchain and run appropriate regression tests, including these starting checks when applicable.

```powershell
npm.cmd --prefix frontend run build
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
cargo test --locked --lib -j 4 -- neuronest::task_contract:: neuronest::session:: movement_requires neuronest::self_correct:: neuronest::agent:: neuronest::live_stream::
cargo test --locked --workspace -j 4 --test v6_core_invariants --test qualification_integrity --test milestone4_accessibility --no-fail-fast
cargo build --locked --workspace --features tauri/custom-protocol -j 4
```

Use `qa/assistant-motion/README.md` for the browser smoke test. Use `qa/qualification/REPORT.md` for reproducible Windows checks. Add tests for the changed paths and at least one failure or interruption per workflow. Resolve the conflicting mouse-takeover expectations without weakening user control. Keep live microphone, authenticated mailbox, game and multi-display evidence separate from simulations. Check for orphan helper processes after tests.

Update `NEURO_TEST_HISTORY.md`, `NEURO_MASTER_ISSUE_REGISTER.md`, `NEURO_HANDOFF.md`, `STATUS.md` and `TEST_REPORT.md`. Report the verified starting state, defects fixed, files changed, before-and-after evidence, exact executable path, unverified IDs and blockers. If the environment limits a session, leave a precise restart point in the ledger. Do not claim Skydive parity without comparable independent runs.

**Begin now by verifying the diamond-armor source and reproducing the first voice-versus-typed failure.**
