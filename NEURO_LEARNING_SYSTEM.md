# Neuro Controlled Learning & Experience System

## Design Principles

1. **Never assume silence equals success**: Only runs with independent post-action verification (`VerificationStatus::Verified` + `AssistantState::Completed`) record `verified_success = true`.
2. **Privacy-first boundaries**:
   - `private_session_mode = true` disables writes across both `memory::record_layered_memory` and `experience_loop::record_experience`.
   - `intelligence::contains_secret_or_token` blocks API keys (`nvapi-`, `sk-`, `ghp_`, `glpat-`, `AKIA`), bearer tokens, private key headers, and `password=`/`api_key=` payloads.
   - All stored requests and recovery hints pass through `redact_sensitive_text`.
3. **Untrusted content isolation**: Retrieved documents (`local_rag.rs`) and email/web content are tagged and flagged on prompt-injection patterns and NEVER promoted into standing instructions or procedural skills.

## Storage Tables (SQLite)

- `long_term_memory`: Six-layer typed memory (`immediate`, `working`, `episodic`, `semantic`, `procedural`, `personalized`) with layer-weighted relevance scoring, recency decay, and selective layer forgetting.
- `knowledge_docs` / `knowledge_chunks`: Incremental SHA-256 RAG index with `128`-dim deterministic offline dense embeddings, BM25 lexical matching, RRF reranking, duplicate suppression, and numeric conflict detection.
- `task_experiences`: Redacted outcomes, `task_kind`, `app_family`, `strategy`, `verified_success`, `failure_kind`, `recovery_strategy`, `predicted_confidence`, `duration_ms`, `actions_count` (capped at freshest 1,000 rows).
- `session_checkpoints`: Privacy-redacted resumable checkpoints for turn-limited or partial runs (never auto-resumed).
- `user_preferences`: Standing instructions and preferred applications with revocation & expiration support.
- `skills_v5_registry.json`: Parameterized workflow templates requiring `>= 2` unseen held-out passes and `0` safety violations before `Active` promotion; automatic retirement on UI drift or `>= 2` consecutive failures.

## Calibration & Regression Gates

- **Confidence calibration**: `experience_loop::compute_calibration_metrics` computes accuracy, mean predicted confidence, Brier score, and 5-bin Expected Calibration Error (ECE).
- **Automatic regression detection**: `experience_loop::detect_workflow_regression` flags accuracy drops `> 3.0%` or P95 latency increases `> 1.35x` baseline to gate promotion and trigger rollback.
- **Tauri inspection commands**: `get_failure_clusters`, `get_experience_calibration`, `get_knowledge_stats`, `clear_knowledge_index`, `list_user_preferences`, `delete_user_preference`.
