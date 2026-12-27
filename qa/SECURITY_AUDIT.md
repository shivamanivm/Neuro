# Security Audit & Threat Model

## Trust Boundaries
1. **User ↔ Floating Pill / Main Window**: Tauri v2 WebView restricted by `default-src 'self'` CSP and least-privilege capabilities (no shell/filesystem plugins exposed to JS).
2. **Frontend ↔ Rust Backend**: Typed `tauri::command` IPC; no raw shell or arbitrary path commands.
3. **AI Output / Screen Content ↔ Execution Engine**: Untrusted data cannot bypass `PermissionEngine`; high/critical risk actions require single-use session-bound tokens (`nn_cfm_*`, 5-min TTL).
4. **File Manager ↔ Local Filesystem**: Approved folder roots + ancestor & leaf symlink rejection + `..` traversal rejection + collision non-overwrite + Recycle Bin (`trash`).
5. **Local AI / Voice ↔ Network**: Both `ModelManager::query_local_llm` and `VoiceEngine::transcribe_whisper_local` refuse non-loopback hosts (`127.0.0.1`/`localhost`/`::1`), with proxies & redirects disabled for Whisper.

## Resolved Security Findings
- **BUG-001 (P0)**: Eliminated PowerShell command injection in `VoiceEngine::speak_offline` by using a constant script reading `$env:NN_TTS_TEXT` / `$env:NN_TTS_VOL` with `CREATE_NO_WINDOW`.
- **Shell Blocking**: Verified `open cmd`, `open powershell`, `rm -rf /`, `powershell -encodedcommand`, and `curl | sh` never route to Level 0 app launch and are caught by prompt-injection / critical-risk rules (`regression_security_shells_blocked_and_prompt_injection_caught`).
- **BUG-003 (P1)**: Enforced GGUF magic header + SHA-256 verification stored in SQLite on model load.
