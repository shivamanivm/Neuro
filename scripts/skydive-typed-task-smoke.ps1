param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [string] $Report,
    [string] $Prompt = 'What is the battery percentage?',
    [string] $ExpectedSummary = 'Battery:',
    [string] $ExpectedError,
    [ValidateSet('verified','unverified')] [string] $ExpectedVerification = 'verified',
    [string] $LocalModel,
    [string] $LocalRuntime
)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$reportPath=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Report)
$root=Split-Path -Parent $reportPath
New-Item -ItemType Directory -Force -Path $root | Out-Null
$exe=(Resolve-Path -LiteralPath $Executable).Path
$dir=New-Item -ItemType Directory -Path (Join-Path $root ('task-smoke-' + [guid]::NewGuid().ToString('N')))
if (Get-Process neuronest -ErrorAction SilentlyContinue) { throw 'Another NeuroNest process is running.' }
$info=[Diagnostics.ProcessStartInfo]::new(($exe))
$info.UseShellExecute=$false
$data=Join-Path $dir.FullName 'data'
$info.EnvironmentVariables['NEURONEST_DATA_DIR']=$data
if ($LocalModel -and $LocalRuntime) {
 $modelDir=New-Item -ItemType Directory -Path (Join-Path $data 'models')
 Copy-Item -LiteralPath (Resolve-Path -LiteralPath $LocalModel).Path -Destination $modelDir.FullName
 $runtimeDir=New-Item -ItemType Directory -Path (Join-Path $data 'runtime')
 Copy-Item -LiteralPath (Resolve-Path -LiteralPath $LocalRuntime).Path -Recurse -Destination (Join-Path $runtimeDir.FullName 'llama-cpp')
} elseif ($LocalModel -or $LocalRuntime) {
 throw 'Provide a model and a runtime directory together.'
}
$info.EnvironmentVariables['WEBVIEW2_USER_DATA_FOLDER']=Join-Path $dir.FullName 'webview'
$appProcess=[Diagnostics.Process]::Start($info)
try {
 $rootElement=[Windows.Automation.AutomationElement]::RootElement
 $nameProperty=[Windows.Automation.AutomationElement]::NameProperty
 $own=[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty,$appProcess.Id)
 $caption=[Windows.Automation.PropertyCondition]::new($nameProperty,'NeuroNest Assistant')
 $target=[Windows.Automation.AndCondition]::new($own,$caption)
 $field=[Windows.Automation.PropertyCondition]::new($nameProperty,'Ask NeuroNest or see live thinking and answers')
 $send=[Windows.Automation.PropertyCondition]::new($nameProperty,'Send instruction')
 $desc=[Windows.Automation.TreeScope]::Descendants
 $timer=[Diagnostics.Stopwatch]::StartNew()
 $edit=$null
 while ($timer.Elapsed.TotalSeconds -lt 18 -and !$edit) {
   $hud=$rootElement.FindFirst([Windows.Automation.TreeScope]::Children,$target)
   if ($hud) { $edit=$hud.FindFirst($desc,$field) }
   if (!$edit) { Start-Sleep -Milliseconds 200 }
 }
 if (!$edit) { throw 'The assistant text field is unavailable to UI Automation.' }
 $edit.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($Prompt)
 $button=$null
 $timer.Restart()
 while ($timer.Elapsed.TotalSeconds -lt 4 -and !$button) {
   $button=$hud.FindFirst($desc,$send)
   if (!$button) { Start-Sleep -Milliseconds 100 }
 }
 if (!$button) { throw 'The app did not expose the submit button after typing.' }
 $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
 if ($ExpectedError) {
   $timer.Restart()
   $notice=$null
   $buttonType=[Windows.Automation.PropertyCondition]::new(
     [Windows.Automation.AutomationElement]::ControlTypeProperty,
     [Windows.Automation.ControlType]::Button)
   while ($timer.Elapsed.TotalSeconds -lt 8 -and !$notice) {
     $notice=$hud.FindAll($desc,$buttonType) | Where-Object { $_.Current.Name -match $ExpectedError } | Select-Object -First 1
     if (!$notice) { Start-Sleep -Milliseconds 100 }
   }
   if (!$notice) { throw 'The HUD did not surface the rejected submission.' }
   $errorText=$notice.Current.Name
   $notice.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
   $timer.Restart()
   $restored=$null
   while ($timer.Elapsed.TotalSeconds -lt 4 -and !$restored) {
     $restored=$hud.FindFirst($desc,$field)
     if (!$restored) { Start-Sleep -Milliseconds 100 }
   }
   if (!$restored -or $restored.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ne $Prompt) {
     throw 'The rejected command was not restored for retry.'
   }
   [ordered]@{
     schema_version=1;workload='typed_submission_error';prompt_preserved=$true
     error=$errorText;executable_sha256=(Get-FileHash $info.FileName).Hash
   } | ConvertTo-Json | Set-Content -LiteralPath $reportPath -Encoding UTF8
   return
 }
 $db=Join-Path $dir.FullName 'data/neuronest.sqlite'
 $timer.Restart()
 $result=$null
 while ($timer.Elapsed.TotalSeconds -lt 90 -and !$result) {
   $query=@"
import sqlite3, sys
from pathlib import Path
with sqlite3.connect(Path(sys.argv[1]).resolve().as_uri() + '?mode=ro', uri=True) as db:
    row = db.execute("select status, verification_status, summary from tasks where instruction = ?", (sys.argv[2],)).fetchone()
    if row:
        print('|'.join(row))
"@
   $result=$query | python - $db $Prompt
   if ($LASTEXITCODE -ne 0) { throw 'Could not read the isolated task database.' }
   if (!$result) { Start-Sleep -Milliseconds 200 }
 }
 if (!$result -or !$result.StartsWith("completed|$ExpectedVerification|") -or $result -notmatch $ExpectedSummary) { throw "Typed workflow did not complete as expected: $result" }
 [ordered]@{schema_version=1;workload='typed_assistant_question';prompt=$Prompt;duration_ms=$timer.ElapsedMilliseconds;result=$result;executable_sha256=(Get-FileHash $info.FileName).Hash} | ConvertTo-Json | Set-Content -LiteralPath $reportPath -Encoding UTF8
} finally {
 if (!$appProcess.HasExited -and $appProcess.CloseMainWindow()) { $null=$appProcess.WaitForExit(7000) }
 if (!$appProcess.HasExited) { $appProcess.Kill(); $appProcess.WaitForExit() }
 $appProcess.Dispose()
}
