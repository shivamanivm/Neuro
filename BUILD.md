# Building NeuroNest

## Prerequisites (Development Only)

End users installing the generated Windows `.exe` / `.msi` installer need **no** development tools (no Rust, Node.js, or Python).

To build from source on Windows 10/11:
- Rust 1.91+ (`cargo`, `rustc`)
- Visual Studio 2022 Build Tools (Desktop development with C++)
- Node.js 20+ (`npm`)

## Development Launch

```powershell
npm run desktop:dev
```

## Production Build & Native Windows Installer

```powershell
npm run desktop:build
```

Generates:
- Native executable: `target/release/neuronest.exe`
- Windows NSIS installer: `target/release/bundle/nsis/NeuroNest_0.1.0_x64-setup.exe`
- Windows MSI installer: `target/release/bundle/msi/NeuroNest_0.1.0_x64_en-US.msi`

## Running Tests

```powershell
# NeuroNest unit, security, file, SQLite, and offline boundary suite
cargo test --test neuronest_suite

# DeskDive upstream core library tests
cargo test --lib

# Frontend TypeScript & Vite production bundle check
npm run test:frontend
```

> **Code Signing Note**: Local builds produce unsigned Windows installers unless Authenticode signing credentials are configured. Windows SmartScreen may show a publisher prompt on first run.
