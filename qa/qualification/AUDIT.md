# Initial findings at 89a326fc9453de9b6e1a5ba1d32c918a9015fb4a

The clean main checkout has a Rust engine, Tauri host, React mascot and dashboard, local Holo2 and Whisper assets and optional NVIDIA routing. The V5 manifest and V6 ledgers predate this revision. Five Python observer tests and the frontend build passed. The Rust workspace baseline was started before changes.

## Failures and gaps before repair

1. Copy checks existence separately from creation and trusts fs::copy without comparing destination content. A concurrent writer can lose data.
2. Copy and archive undo can send replacements to Trash when either hash is unavailable. Legacy copies have no content identity. A planned journal is insufficient evidence of ownership.
3. ZIP creation drops directory enumeration errors and reads entire single files into memory. Both digest helpers allocate whole files.
4. Excel extraction collapses sparse rows, sorts sheet10 before sheet2 and silently ignores unreadable worksheets.
5. The floating assistant hides even focused input, loses rejected commands and nests the form under a non-keyboard voice button. The typed desktop test expects obsolete controls.
6. The Calculator observer depends on a top-level English window name and accepts negative results for positive expectations. Trace persistence waits for terminal or stop acknowledgement.
7. The generic action engine and older benchmark results establish no current per-operation proof for Office, creative tools, IDEs, communications, gameplay or workflows A through J. No matching Skydive runtime, sandbox credentials or human voice session established.

## Scope

matrix.csv preserves the supplied order across 20 categories including 10 workflows and three comparison claims. Related modules are under src/neuronest. Partial means a supporting subsystem exists and the exact operation remains unqualified. It does not establish individual support. Review the source and outcome before upgrading any status. The existing frozen suites remain separate.

## Additional failures found by running the unchanged tests

- The dispatcher used intent keywords in place of a separate approval. Installation bypassed upfront approval. The browser allowed repeat authorizations on a once-only click. The structured planner was disabled unconditionally.
- Two original test processes stalled while handling a low-memory profile and a sensitive compound task. Both were stopped separately. Both complete on the updated paths. The staged runtime version probe also timed out once and passed on a later isolated run.
- The old optimization suite expected a smaller action batch, longer model output budgets, a Quit control and a disabled manual mouse takeover default. The V6 suite requires the opposite default. The enabled takeover default stays in effect.
- A site-specific homepage label violated the generic router invariant. The assistant lacked docking and screen pause controls. A dry destination lookup could create parent directories before dispatch.
- The hardware report treated an absent voice artifact as a pass and accepted an unverified release digest. The new report records missing inputs as blocked and computes the actual executable hash.
- Concurrent builds and overlapping model checks interfered with intermediate runs. A separate executable launcher initially omitted Cargo package environment metadata. The final results include the affected reruns. A changed foreground window also interrupted a perception run. The check aborted before recording an unrelated capture.
