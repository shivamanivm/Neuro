# NeuroNest Security Model

NeuroNest enforces security independently of any AI model.

## Guarantees

1. **Deny-by-Default Permissions**: Every sensitive capability (`screen_capture`, `microphone`, `computer_control`, `clipboard`, `file_access`, `network_access`, `system_changes`) starts denied in SQLite and must be explicitly granted by the user.
2. **Session-Bound Confirmations**: High-risk and critical actions issue single-use cryptographic confirmation tokens (`nn_cfm_*`) with a 5-minute TTL. Tokens cannot be replayed, forged, or approved by untrusted content or external callers.
3. **No Unrestricted Shell Execution**: Level 0 commands use typed allowlists and direct process spawning without passing arguments through a shell.
4. **Prompt-Injection & Shell-Escape Guard**: Untrusted inputs are scanned for prompt-override, confirmation-bypass, and obfuscated shell markers before routing.
5. **Loopback-Only Local AI & Voice**: Both `ModelManager::query_local_llm` and `VoiceEngine::transcribe_whisper_local` refuse non-loopback hosts (`127.0.0.1`, `localhost`, `::1`), and Whisper disables proxies and redirects.
6. **Scoped Filesystem & Recycle Bin**: File operations enforce approved folder roots, reject `..` traversal and symlinks, use the OS Recycle Bin / Trash instead of permanent deletion, and record reversible actions in SQLite for undo.
7. **Least-Privilege Tauri WebView**: Restrictive CSP (`default-src 'self'`) and minimal window/event capabilities — no shell or arbitrary filesystem plugins exposed to JavaScript.
8. **Emergency Stop & Physical Takeover**: Visible Stop button, Escape handling, and DeskDive's low-level input takeover hooks immediately halt execution, clear pending confirmations, and stop microphone/TTS streams.
