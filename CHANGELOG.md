# Changelog

## 0.1.0 — Initial NeuroNest Release (2026-12-20)
- Built on DeskDive `v0.4.0` (`7f4f1fe3`) and `computer-use` `v0.4.0` (`780bb89e`).
- Added 4-level Resource-Aware Task Router (`Level 0` model-free -> `Level 1` local LLM -> `Level 2` native UIA -> `Level 3` vision/OCR).
- Added Hardware & Resource Manager with 4 profiles (`Lite`, `Balanced`, `Advanced`, `Pro`) and live CPU/RAM/pressure monitoring.
- Added Local Model Manager for Qwen3.5 GGUF models (`0.8B`, `2B`, `4B` `Q4_K_M`) with explicit download consent, progress, SHA-256 verification, cancellation, deletion, and loopback `llama.cpp` integration.
- Added Deny-by-Default Permission Engine, session-bound confirmation tokens, and prompt-injection protection.
- Added Safe Local File Manager with approved folder scopes, traversal/symlink protection, Recycle Bin deletion, duplicate detection, organize preview, and SQLite-backed undo.
- Added Offline Voice Engine (`cpal` live RMS waveform, loopback `whisper.cpp` STT, offline Windows SAPI TTS).
- Built Skydive-inspired floating desktop assistant pill and secondary control window in Tauri v2 + React + TypeScript + Tailwind CSS.
- Added automated unit, integration, security, and offline test suite (`tests/neuronest_suite.rs`).
