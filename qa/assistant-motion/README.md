# Assistant motion checks

![Idle](idle.png) ![Completion salute](salute.png) ![Listening](listen.png)

Chrome rendered the actual React canvas at 2x scale on a dark test background. The test substitutes local events for the desktop bridge and uses no microphone or live commands.

## Reproduce from the repository root

Use an installed Chrome with the frontend dependencies present. The browser driver can stay outside the project.

```powershell
npm.cmd install --prefix "$env:TEMP/nn-visual" playwright-core@1.66.1 --no-audit --no-fund
$env:NODE_PATH="$env:TEMP/nn-visual/node_modules"
node scripts/assistant-motion-smoke.cjs
```

## Local observations on 2026-12-28

| Three-second idle sample | ab6583d | Armored assistant |
|---|---:|---:|
| Startup data requests excluding resize | 12 | 2 |
| Canvas draws | 147 | 68 |
| Total time in drawing callbacks | 274 ms | 153 ms |

The earlier sample used the same draw counter and timer in a temporary harness. Timings vary with host load. The measurement excludes GPU work, native inference and other processes. The idle target is 24 fps and the active target is 60 fps, subject to available frames.

The automated check covers completion, the reduced-motion preference, listening, visibility changes and dashboard polling. The previews were captured separately. The local Windows debug executable also passed the isolated typed folder-copy fixture with independent hash verification. No live microphone, sustained GPU load or multi-display tests were run for this change.
