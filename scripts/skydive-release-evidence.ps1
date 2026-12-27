param(
    [Parameter(Mandatory)] [string] $BuildDirectory,
    [Parameter(Mandatory)] [string] $Report
)

$ErrorActionPreference = 'Stop'
$build = (Resolve-Path -LiteralPath $BuildDirectory).Path
$exe = Join-Path $build 'release/neuronest.exe'
$msi = Join-Path $build 'release/bundle/msi/NeuroNest_0.1.0_x64_en-US.msi'
$nsis = Join-Path $build 'release/bundle/nsis/NeuroNest_0.1.0_x64-setup.exe'
$files = foreach ($path in @($exe, $msi, $nsis)) {
    $item = Get-Item -LiteralPath $path
    [ordered]@{
        path = $item.FullName
        bytes = $item.Length
        sha256 = (Get-FileHash -LiteralPath $item.FullName).Hash
        authenticode = (Get-AuthenticodeSignature -LiteralPath $item.FullName).Status.ToString()
    }
}

$evidence = foreach ($name in @('hardening-startup-neuronest.json', 'hardening-startup-neuronest-assistant.json', 'hardening-battery.json', 'hardening-local-answer.json')) {
    $path = Join-Path $build $name
    if (!(Test-Path -LiteralPath $path)) {
        [ordered]@{ report=$name; matches_executable=$false; passed=$false }
        continue
    }
    $data = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
    $matches = $data.executable_sha256 -eq $files[0].sha256
    $passed = switch ($data.workload) {
        'isolated_windows_startup' { $data.window_ready -and $data.graceful_exit }
        'typed_assistant_question' { $data.result -like 'completed|*' }
        default { $false }
    }
    [ordered]@{ report=$name; matches_executable=$matches; passed=($matches -and $passed) }
}
$evidencePass = @($evidence | Where-Object { !$_.passed }).Count -eq 0
[ordered]@{
    schema_version = 1
    artifacts = @($files)
    integration_smoke_passed = $evidencePass
    evidence = @($evidence)
    production_approved = $false
    open_production_gates = @(
        'live model-driven native workflows and exact held-action approval'
        'physical takeover latency and multilingual microphone workflows'
        'continuous adaptive perception and comparable end-to-end benchmarks'
        'installed upgrade and uninstall verification'
    )
} | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $Report -Encoding UTF8
if (!$evidencePass) { exit 1 }
