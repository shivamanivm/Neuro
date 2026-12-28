param([Parameter(Mandatory)] [string] $Report, [string] $TestBinary)
$ErrorActionPreference = 'Stop'
$reportPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Report)
Add-Type -AssemblyName System.Windows.Forms
$form = [Windows.Forms.Form]::new()
$form.Text = 'NeuroNest perception fixture ' + [Guid]::NewGuid().ToString('N')
$form.Width = 700
$form.Height = 430
$form.StartPosition = 'CenterScreen'
$form.TopMost = $true
$button = [Windows.Forms.Button]::new()
$button.Text = 'Fixture button'
$button.Left = 24
$button.Top = 24
$button.Width = 150
$form.Controls.Add($button)
$env:NEURO_CAPTURE_FIXTURE_TITLE = $form.Text
$env:NEURO_CAPTURE_REPORT = $reportPath
$form.Show()
$form.Activate()
[Windows.Forms.Application]::DoEvents()
if ([Windows.Forms.Form]::ActiveForm -ne $form) {
    $form.Dispose()
    throw 'Fixture does not own focus. No capture attempted.'
}
$child = $null
try {
    if ($TestBinary) {
        $cargo = (Resolve-Path -LiteralPath $TestBinary).Path
        $argsList = 'measure_visual_perception --ignored --exact'
    } else {
        $cargo = (Get-Command cargo -ErrorAction Stop).Source
        $argsList = 'test --offline --test skydive_perception measure_visual_perception -- --ignored --exact'
    }
    $child = Start-Process -FilePath $cargo -ArgumentList $argsList -WindowStyle Hidden -PassThru
    while (!$child.HasExited) {
        [Windows.Forms.Application]::DoEvents()
        Start-Sleep -Milliseconds 25
    }
    if ($child.ExitCode -ne 0) { throw "Perception fixture failed ($($child.ExitCode))." }
} finally {
    if ($child) { $child.Dispose() }
    $form.Dispose()
}
