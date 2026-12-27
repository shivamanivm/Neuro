param([Parameter(Mandatory)] [string] $Report)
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
$child = $null
try {
    $cargo = (Get-Command cargo -ErrorAction Stop).Source
    $child = Start-Process -FilePath $cargo -ArgumentList 'test --offline --test skydive_perception measure_visual_perception -- --ignored --exact' -WindowStyle Hidden -PassThru
    while (!$child.HasExited) {
        [Windows.Forms.Application]::DoEvents()
        Start-Sleep -Milliseconds 25
    }
    if ($child.ExitCode -ne 0) { throw "Perception fixture failed ($($child.ExitCode))." }
} finally {
    if ($child) { $child.Dispose() }
    $form.Dispose()
}
