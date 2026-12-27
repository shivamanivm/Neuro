param(
    [Parameter(Mandatory)] [string] $Server,
    [Parameter(Mandatory)] [string] $Model,
    [Parameter(Mandatory)] [string] $Report,
    [int] $Port = 21986
)
$ErrorActionPreference = 'Stop'
$serverPath = (Resolve-Path -LiteralPath $Server).Path
$modelPath = (Resolve-Path -LiteralPath $Model).Path
$reportPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Report)
$parent = Split-Path -Parent $reportPath
New-Item -ItemType Directory -Force -Path $parent | Out-Null
if (Get-NetTCPConnection -State Listen -LocalPort $Port -ErrorAction SilentlyContinue) {
    throw "Port $Port is already in use."
}
Add-Type -AssemblyName System.Speech
$wav = Join-Path $parent 'whisper-english-fixture.wav'
$tts = [System.Speech.Synthesis.SpeechSynthesizer]::new()
try {
    $format = [System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(16000, 'Sixteen', 'Mono')
    $tts.SetOutputToWaveFile($wav, $format)
    $tts.Speak('Open the calculator')
} finally {
    $tts.Dispose()
}
$clock = [Diagnostics.Stopwatch]::StartNew()
$serverArgs = @('--host','127.0.0.1','--port',"$Port",'-m',('"' + $modelPath + '"'),'-t','6','-l','auto','-bo','1','-bs','1','-ac','384','-fa','--suppress-nst','--no-timestamps','--no-gpu')
$p = Start-Process -FilePath $serverPath -ArgumentList $serverArgs -WorkingDirectory (Split-Path -Parent $serverPath) -PassThru -WindowStyle Hidden -RedirectStandardError "$reportPath.stderr.log" -RedirectStandardOutput "$reportPath.stdout.log"
try {
    $base = "http://127.0.0.1:$Port"
    $healthy = $false
    while ($clock.Elapsed.TotalSeconds -lt 30 -and !$p.HasExited) {
        try {
            $null = Invoke-WebRequest "$base/" -UseBasicParsing -TimeoutSec 2
            $healthy = $true
            break
        } catch { }
        Start-Sleep -Milliseconds 150
    }
    if (!$healthy) { throw "Whisper did not become ready. See $reportPath.stderr.log" }
    $startup = $clock.ElapsedMilliseconds
    $samples = foreach ($iteration in 1..3) {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $json = curl.exe --fail --silent --show-error --max-time 30 -F "file=@$wav" -F 'response_format=json' "$base/inference"
        if ($LASTEXITCODE -ne 0) { throw "Whisper request failed with exit code $LASTEXITCODE" }
        $response = $json | ConvertFrom-Json
        [pscustomobject]@{iteration=$iteration; latency_ms=$timer.ElapsedMilliseconds; transcript=$response.text.Trim(); match=($response.text.Trim().TrimEnd('.') -ieq 'Open the calculator')}
    }
    [ordered]@{schema_version=1; workload='synthetic_english_utterance'; model=(Split-Path -Leaf $modelPath); startup_ms=$startup; samples=@($samples)} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $reportPath -Encoding UTF8
    if ($samples | Where-Object { !$_.match }) { throw "Transcript mismatch. See $reportPath" }
} finally {
    if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() }
    $p.Dispose()
}
