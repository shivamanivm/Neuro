param(
    [Parameter(Mandatory)] [string] $Server,
    [Parameter(Mandatory)] [string] $Model,
    [Parameter(Mandatory)] [string] $Report,
    [int] $Port = 21985,
    [int] $GpuLayers = 0,
    [string] $Device
)
$ErrorActionPreference = 'Stop'
$serverPath = (Resolve-Path -LiteralPath $Server).Path
$modelPath = (Resolve-Path -LiteralPath $Model).Path
$reportPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Report)
if (Get-NetTCPConnection -State Listen -LocalPort $Port -ErrorAction SilentlyContinue) {
    throw "Port $Port is already in use."
}
$parent = Split-Path -Parent $reportPath
New-Item -ItemType Directory -Force -Path $parent | Out-Null
$base = "http://127.0.0.1:$Port"
$key = [Guid]::NewGuid().ToString("N")
$keyPath = Join-Path $parent ("llama-key-" + [Guid]::NewGuid().ToString("N"))
[IO.File]::WriteAllText($keyPath, $key)
$headers = @{ Authorization = "Bearer $key" }
$argsForServer = @('--host','127.0.0.1','--port',"$Port",'-m',('"' + $modelPath + '"'),'-c','2048','-ngl',"$GpuLayers",'-t','6','-lv','4','--api-key-file',([string][char]34 + $keyPath + [char]34))
if ($Device) { $argsForServer += @('--device', $Device) }
$clock = [Diagnostics.Stopwatch]::StartNew()
$serverProcess = $null
try {
    $serverProcess = Start-Process -FilePath $serverPath -ArgumentList $argsForServer -WorkingDirectory $parent -PassThru -WindowStyle Hidden -RedirectStandardError "$reportPath.stderr.log" -RedirectStandardOutput "$reportPath.stdout.log"
    $healthy = $false
    while ($clock.Elapsed.TotalSeconds -lt 30 -and !$serverProcess.HasExited) {
        try {
            $health = Invoke-RestMethod "$base/health" -Headers $headers -TimeoutSec 2
            if ($health.status -eq 'ok') { $healthy = $true; break }
        } catch { }
        Start-Sleep -Milliseconds 150
    }
    if (!$healthy) { throw "Server did not reach health. See $reportPath.stderr.log" }
    $readyMs = $clock.ElapsedMilliseconds
    $samples = foreach ($index in 1..4) {
        $body = @{ messages = @(@{role='user';content='Name three colors in a comma-separated list.'}); max_tokens=24; temperature=0; stream=$false } | ConvertTo-Json -Depth 4 -Compress
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $reply = Invoke-RestMethod "$base/v1/chat/completions" -Headers $headers -Method Post -ContentType 'application/json' -Body $body -TimeoutSec 30
        $elapsed = $timer.ElapsedMilliseconds
        $serverProcess.Refresh()
        [pscustomobject]@{
            iteration = $index
            latency_ms = $elapsed
            prompt_tokens = $reply.usage.prompt_tokens
            completion_tokens = $reply.usage.completion_tokens
            response_present = ![string]::IsNullOrWhiteSpace($reply.choices[0].message.content)
            server_working_set_bytes = $serverProcess.WorkingSet64
        }
    }
    if ($samples | Where-Object { !$_.response_present }) { throw 'A local inference response was empty.' }
    [ordered]@{
        schema_version = 1
        workload = 'standalone_llama_cpp_chat'
        model = Split-Path -Leaf $modelPath
        model_sha256 = (Get-FileHash -LiteralPath $modelPath).Hash
        gpu_layers_requested = $GpuLayers
        device_requested = $Device
        health_ready_ms = $readyMs
        samples = @($samples)
    } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $reportPath -Encoding UTF8
} finally {
    if ($serverProcess) {
        if (!$serverProcess.HasExited) { $serverProcess.Kill(); $serverProcess.WaitForExit() }
        $serverProcess.Dispose()
    }
    Remove-Item -LiteralPath $keyPath -ErrorAction SilentlyContinue
}
