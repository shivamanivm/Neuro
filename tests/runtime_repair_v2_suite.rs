//! Neuro V2 P0 Local Runtime Validation, Transactional Staging, Self-Repair & Rollback Suite.
//!
//! Verifies all runtime integrity invariants required by `03_Implementation/01_Runtime_repair.md`:
//! - Zero-byte, truncated, corrupt-PE, and DLL-incomplete `llama-server.exe` bundles are REJECTED.
//! - Untrusted arbitrary `PATH` binaries are never adopted.
//! - Transactional staging uses isolated `staging-<uuid>` directories, enforces ZIP traversal
//!   limits, validates PE + DLLs + `--version`, commits `active_version.json` atomically, and
//!   preserves last-known-good on failed/corrupt/malicious updates.
//! - Corrupting a committed active version automatically rolls back to the prior healthy version.

use std::io::Write;
use std::path::{Path, PathBuf};

use deskdive::neuronest::models::{
    probe_llama_runtime_version, validate_llama_runtime_static, ModelManager,
};

fn make_temp_profile(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "neuronest_rt_v2_{tag}_{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp profile");
    dir
}

/// Construct a minimal structurally valid x64 Windows PE header (8192 bytes) for static validation tests.
fn synthetic_valid_pe_bytes(total_len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; total_len.max(8192)];
    buf[0] = b'M';
    buf[1] = b'Z';
    let pe_off: u32 = 0x80;
    buf[60..64].copy_from_slice(&pe_off.to_le_bytes());
    let off = pe_off as usize;
    buf[off..off + 4].copy_from_slice(b"PE\0\0");
    // x86_64 machine type 0x8664
    buf[off + 4..off + 6].copy_from_slice(&0x8664u16.to_le_bytes());
    buf
}

fn write_zip_entries(zip_path: &Path, entries: &[(&str, Vec<u8>)]) {
    let f = std::fs::File::create(zip_path).expect("create zip");
    let mut zw = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    for (name, data) in entries {
        zw.start_file(*name, opts).expect("start zip entry");
        zw.write_all(data).expect("write zip entry");
    }
    zw.finish().expect("finish zip");
}

fn build_synthetic_bundle_zip(zip_path: &Path, marker_byte: u8) {
    let mut exe = synthetic_valid_pe_bytes(16 * 1024);
    exe[4096] = marker_byte;
    let dll_small = vec![0x90u8; 4096];
    let dll_impl = vec![0x90u8; 1_100_000];
    write_zip_entries(
        zip_path,
        &[
            ("llama-server.exe", exe),
            ("ggml.dll", dll_small.clone()),
            ("ggml-base.dll", dll_small.clone()),
            ("llama.dll", dll_small),
            ("llama-server-impl.dll", dll_impl),
        ],
    );
}

#[test]
fn rejects_zero_byte_truncated_corrupt_pe_and_missing_dlls() {
    let root = make_temp_profile("reject_bad");
    let models_dir = root.join("models");
    let runtime_dir = root.join("runtime");
    std::fs::create_dir_all(&runtime_dir).unwrap();

    // 1. Zero-byte executable MUST be rejected by both validator and find_llama_server()
    let bin = runtime_dir.join("llama-server.exe");
    std::fs::write(&bin, b"").unwrap();
    let err = validate_llama_runtime_static(&bin).unwrap_err();
    assert!(
        err.contains("0 bytes"),
        "expected 0-byte diagnostic, got: {err}"
    );
    let mgr = ModelManager::with_dirs(models_dir.clone(), runtime_dir.clone());
    assert!(
        mgr.find_llama_server().is_none(),
        "find_llama_server MUST NOT accept 0-byte executable"
    );
    let diag = mgr
        .diagnose_runtime_issue()
        .expect("diagnose_runtime_issue must report corrupt 0-byte binary");
    assert!(diag.contains("0 bytes") && diag.contains("Repair"));

    // 2. Truncated executable (< 4096 bytes) rejected
    std::fs::write(&bin, b"MZtruncated").unwrap();
    let err = validate_llama_runtime_static(&bin).unwrap_err();
    assert!(err.contains("Truncated"), "expected truncated err: {err}");
    assert!(mgr.find_llama_server().is_none());

    // 3. Large garbage non-PE rejected
    std::fs::write(&bin, vec![0xABu8; 16384]).unwrap();
    let err = validate_llama_runtime_static(&bin).unwrap_err();
    assert!(err.contains("MZ"), "expected missing MZ err: {err}");
    assert!(mgr.find_llama_server().is_none());

    // 4. Valid PE thin stub WITHOUT companion DLLs rejected
    std::fs::write(&bin, synthetic_valid_pe_bytes(16384)).unwrap();
    let err = validate_llama_runtime_static(&bin).unwrap_err();
    assert!(
        err.contains("Incomplete llama.cpp DLL bundle"),
        "expected missing DLL bundle err: {err}"
    );
    assert!(mgr.find_llama_server().is_none());

    // 5. Add core DLLs without llama-server-impl.dll -> thin stub STILL rejected!
    std::fs::write(runtime_dir.join("ggml.dll"), vec![1u8; 4096]).unwrap();
    std::fs::write(runtime_dir.join("ggml-base.dll"), vec![1u8; 4096]).unwrap();
    std::fs::write(runtime_dir.join("llama.dll"), vec![1u8; 4096]).unwrap();
    let err = validate_llama_runtime_static(&bin).unwrap_err();
    assert!(
        err.contains("llama-server-impl.dll"),
        "expected missing llama-server-impl.dll err: {err}"
    );

    // 6. Add llama-server-impl.dll (>= 1 MiB) -> static validation passes
    std::fs::write(runtime_dir.join("llama-server-impl.dll"), vec![1u8; 1_100_000]).unwrap();
    let ok = validate_llama_runtime_static(&bin).expect("complete bundle should validate");
    assert!(ok.pe_valid && ok.thin_launcher && ok.dll_count >= 4);
    assert_eq!(mgr.find_llama_server().as_deref(), Some(bin.as_path()));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn transactional_staging_preserves_lkg_on_corrupt_traversal_and_rolls_back() {
    let root = make_temp_profile("tx_lkg");
    let models_dir = root.join("models");
    let runtime_dir = root.join("runtime");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let mgr = ModelManager::with_dirs(models_dir, runtime_dir.clone());

    // Commit Version 1 (static probe only for synthetic PE)
    let zip_v1 = root.join("v1.zip");
    build_synthetic_bundle_zip(&zip_v1, 0x11);
    let val_v1 = mgr
        .install_runtime_from_archive(&zip_v1, "v1-lkg", false)
        .expect("v1 commit must succeed");
    assert_eq!(
        mgr.find_llama_server().as_deref(),
        Some(val_v1.binary_path.as_path())
    );

    // Attempt 1: Malicious path-traversal ZIP -> MUST fail and preserve v1!
    let zip_evil = root.join("evil.zip");
    write_zip_entries(&zip_evil, &[("../escape.dll", b"pwn".to_vec())]);
    let err = mgr
        .install_runtime_from_archive(&zip_evil, "v2-evil", false)
        .unwrap_err();
    assert!(
        err.contains("unsafe path"),
        "expected path traversal refusal, got: {err}"
    );
    assert_eq!(
        mgr.find_llama_server().as_deref(),
        Some(val_v1.binary_path.as_path()),
        "last known good must remain active after traversal attack"
    );

    // Attempt 2: Corrupt truncated ZIP -> MUST fail and preserve v1!
    let zip_corrupt = root.join("corrupt.zip");
    std::fs::write(&zip_corrupt, b"PK\x03\x04corrupted-truncation").unwrap();
    assert!(mgr
        .install_runtime_from_archive(&zip_corrupt, "v2-corrupt", false)
        .is_err());
    assert_eq!(
        mgr.find_llama_server().as_deref(),
        Some(val_v1.binary_path.as_path())
    );

    // Attempt 3: ZIP with 0-byte llama-server.exe -> MUST fail and preserve v1!
    let zip_zero = root.join("zero.zip");
    write_zip_entries(&zip_zero, &[("llama-server.exe", vec![])]);
    assert!(mgr
        .install_runtime_from_archive(&zip_zero, "v2-zero", false)
        .is_err());
    assert_eq!(
        mgr.find_llama_server().as_deref(),
        Some(val_v1.binary_path.as_path())
    );

    // Verify ZERO leftover staging-* dirs or .install.lock after failed installs
    for entry in std::fs::read_dir(&runtime_dir).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        assert!(
            !name.starts_with("staging-") && name != ".install.lock",
            "leftover transient artifact found: {name}"
        );
    }

    // Commit Version 2 cleanly
    let zip_v2 = root.join("v2.zip");
    build_synthetic_bundle_zip(&zip_v2, 0x22);
    let val_v2 = mgr
        .install_runtime_from_archive(&zip_v2, "v2-new", false)
        .expect("v2 commit must succeed");
    assert_ne!(val_v1.binary_sha256, val_v2.binary_sha256);
    assert_eq!(
        mgr.find_llama_server().as_deref(),
        Some(val_v2.binary_path.as_path())
    );

    // Simulate active Version 2 corruption (0-byte truncation on disk) -> MUST auto-rollback to Version 1!
    std::fs::write(&val_v2.binary_path, b"").unwrap();
    let rolled_back = mgr
        .find_llama_server()
        .expect("must roll back to intact v1 version");
    assert_eq!(rolled_back, val_v1.binary_path);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn repairs_zero_byte_profile_with_real_installed_llama_runtime_and_runs_version_probe() {
    let installed_dir = PathBuf::from(
        std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "C:\\Users\\shiva\\AppData\\Local".into()),
    )
    .join("NeuroNest")
    .join("runtime")
    .join("llama-cpp");
    let installed_exe = installed_dir.join("llama-server.exe");
    if !installed_exe.is_file() {
        eprintln!(
            "Skipping real-binary repair test: {} not present",
            installed_exe.display()
        );
        return;
    }

    let root = make_temp_profile("real_repair");
    let models_dir = root.join("models");
    let runtime_dir = root.join("runtime");
    std::fs::create_dir_all(&runtime_dir).unwrap();

    // Stage a genuine 0-byte managed executable like RT-03 setup
    let broken_bin = runtime_dir.join("llama-server.exe");
    std::fs::write(&broken_bin, b"").unwrap();
    let mgr = ModelManager::with_dirs(models_dir, runtime_dir.clone());
    assert!(
        mgr.find_llama_server().is_none(),
        "0-byte runtime must not be returned as valid"
    );

    // Package the real installed llama-cpp files into a disposable trusted repair ZIP
    let repair_zip = root.join("trusted_llama_repair.zip");
    {
        let f = std::fs::File::create(&repair_zip).expect("create repair zip");
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for entry in std::fs::read_dir(&installed_dir).unwrap().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let low = name.to_lowercase();
            if low == "llama-server.exe" || low.ends_with(".dll") {
                zw.start_file(&name, opts).unwrap();
                let mut src = std::fs::File::open(&p).unwrap();
                std::io::copy(&mut src, &mut zw).unwrap();
            }
        }
        zw.finish().unwrap();
    }

    // Run full transactional repair WITH live `--version` execution probe!
    let committed = mgr
        .install_runtime_from_archive(&repair_zip, "b13525-verified", true)
        .expect("transactional repair from trusted real runtime archive must succeed");
    assert!(committed.pe_valid);
    assert!(committed.binary_bytes >= 4096);
    assert!(committed.has_vulkan_dll || committed.has_cuda_dll || committed.dll_count >= 4);

    // Confirm find_llama_server() resolves to the committed version (bypassing the old 0-byte file in root!)
    let active = mgr
        .find_llama_server()
        .expect("repaired runtime must now resolve");
    assert_eq!(active, committed.binary_path);
    let version = probe_llama_runtime_version(&active).expect("live --version probe must pass");
    println!(
        "[RUNTIME_REPAIR_PROOF] binary={} bytes={} sha256={} dlls={} vulkan={} version={}",
        active.display(),
        committed.binary_bytes,
        committed.binary_sha256,
        committed.dll_count,
        committed.has_vulkan_dll,
        version
    );
    assert!(
        version.to_lowercase().contains("version"),
        "expected version output, got: {version}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
