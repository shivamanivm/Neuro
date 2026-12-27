# Project Skydive Windows integration

Build from the NeuroNest directory in PowerShell. Use the workspace's existing Rust, MSVC, Node, and WebView2 installations.

```powershell
npm.cmd ci
npm.cmd --prefix frontend ci
$env:CARGO_TARGET_DIR = Join-Path (Split-Path -Parent (Get-Location).Path) 'build'
npm.cmd run desktop:build
```

Tauri writes the executable to `$env:CARGO_TARGET_DIR\release\neuronest.exe` and the installer bundles under `release\bundle`.

To launch with an explicit data directory under Downloads:

```powershell
$env:NEURONEST_DATA_DIR = Join-Path $env:USERPROFILE 'Downloads\NeuroNestData'
$env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $env:NEURONEST_DATA_DIR 'WebView2'
& (Join-Path $env:CARGO_TARGET_DIR 'release\neuronest.exe')
```

The data root contains the database, `models`, and `runtime`. An explicit root starts with its own settings unless it already contains the application database. The application continues to recognize the existing local data directory when no override is supplied. Models and microphone permissions must be configured for the selected data root. Enable continuous listening in Settings, then turn on the microphone in the app. Permission grants and settings saves do not activate it.

Run the startup smoke measurement with other NeuroNest instances closed:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\skydive-windows-smoke.ps1 `
  -Executable (Join-Path $env:CARGO_TARGET_DIR 'release\neuronest.exe') `
  -Report ..\build\startup-smoke.json
```

The measurement records time to a Windows window handle and the native process working set at that point. It uses isolated app data. It does not measure WebView2 process-tree memory, model readiness, or desktop task success.

Batch continuation requires a current goal revision, a matching native target, and independent verification of the previous step. The agent gives queued native dispatch two seconds to begin after submission to its worker. This deadline cannot interrupt a native call that has already begun. Existing launch and browser navigation paths require further integration. Held sends and direct DOM mutation remain disabled pending dispatcher-backed approval and target checks.

For a standalone CPU inference benchmark, point the harness at a local llama.cpp executable and an installed GGUF. The harness binds to loopback and exits its own server after the run.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\skydive-local-inference.ps1 `
  -Server <path-to-llama-server.exe> -Model <path-to-model.gguf> `
  -Report ..\build\local-cpu-inference.json -Device none
```

For the GPU variant on the measured HP Victus, use `-GpuLayers 99 -Device Vulkan1` with a different report path. Confirm the device name with `llama-server --list-devices` on other machines. The JSON reports startup time, request latency, token counts, and native server working set. The server log records GPU offload.

## Optional NVIDIA Nemotron text answers

Set `NVIDIA_API_KEY` in the environment of the desktop process. Enable Network Access in the app, then type `/nemotron` followed by a question in the standard command field. This uses NVIDIA-hosted Nemotron 3 Ultra 550B. The explicit command sends its text to NVIDIA. Screenshots, microphone data, application context, and history stay out of this request. The reply is shown as text and cannot invoke tools. Normal commands keep the local pipeline.

The model card lists up to 1M context. This command caps a single prompt at 64 KiB and output at 1,536 tokens. Use the local pipeline when operating offline. A configured key and account access to the model are needed for an authenticated request. See the [NVIDIA model and endpoint](https://build.nvidia.com/nvidia/nemotron-3-ultra-550b-a55b).


The startup harness waits for both windows owned by the launched process. Pass `-CloseWindowTitle 'NeuroNest Assistant'` to test closing from the floating window. Run the typed workflow with Python 3 available and other NeuroNest instances closed.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\skydive-typed-task-smoke.ps1 `
  -Executable (Join-Path $env:CARGO_TARGET_DIR 'release\neuronest.exe') `
  -Report ..\build\typed-battery.json
```

To test local text inference through the app, supply a GGUF via `-LocalModel` and the directory containing the compatible llama.cpp executable via `-LocalRuntime`. Provide a read-only question via `-Prompt`, an expected response pattern via `-ExpectedSummary`, and `-ExpectedVerification unverified`. The harness copies the inference files into an isolated profile next to the report.

## Local model startup and budget

The desktop host preloads eligible model weights without submitting a background chat request. Whisper is started on demand. Model loading is serialized, and automatic model selection uses the configured RAM budget. Text inference prefers an eligible text model when no model is already active. Vision requests can switch from a managed text model to an eligible visual model. An explicitly active Ollama model remains selected. A CPU fallback is skipped when the available system RAM is below the model estimate. These checks are estimates and do not substitute for resource limits enforced by the runtime.

## Production acceptance

The Windows integration build has a reproducible packaging and smoke check. Release acceptance still requires the following evidence on the same build.

| Gate | Required evidence |
| --- | --- |
| Startup and packaging | Both windows open and close, MSI payload extracted and launched, upgrade and uninstall verified in an isolated Windows profile |
| Native workflows | Verified local model workflows for window management, clicking, Unicode text, drag and drop, scrolling, and scoped file operations |
| Action authorization | Held action resumes once, through the dispatcher, after a fresh independent approval for the exact target and operation |
| Interruption | Measured physical takeover, emergency stop, and mic mute across queued actions and actions already in progress |
| Screen and voice | Adaptive perception and semantic updates, real microphone barge-in, corrections, and multilingual workloads |
| Performance | Comparable before and after workload measurements with stage latency, completion rate, whole-process-tree memory and GPU usage |
| Optional cloud | Authenticated Nemotron response with privacy and permission checks in place |

Existing standalone model timing and synthetic voice reports establish component behavior. They do not meet the native workflow, takeover, or real microphone gates. Keep integration artifacts separate from a production release until the gates pass.

Generate the integration evidence report after the four checks produce their current JSON files in the build directory.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\skydive-release-evidence.ps1 `
  -BuildDirectory $env:CARGO_TARGET_DIR -Report (Join-Path $env:CARGO_TARGET_DIR 'production-evidence.json')
```

The four expected reports are `hardening-startup-neuronest.json`, `hardening-startup-neuronest-assistant.json`, `hardening-battery.json`, and `hardening-local-answer.json`. The evidence command checks the active executable hash and records signature status for each artifact. It does not approve a production release.

## Generative desktop behavior

The model plans each open-ended desktop task from the user's instruction and current observations. Generic native tools validate and execute individual actions. Tool permissions, emergency stop, target checks, and local system readings use deterministic code. The assistant does not select a recorded workflow by matching the wording of a request. An ambiguous target calls for clarification, and a stale target requires fresh observation.

Read-only browser context can inform planning. Direct DOM mutation is blocked in this build. The native action boundary and independent approval requirement still apply to plans generated from browser or screen content.
