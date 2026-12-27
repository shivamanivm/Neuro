# Read-only inventory. Does not run untrusted binaries or download anything.
param([string]$Root = "$env:LOCALAPPDATA\NeuroNest")
$ErrorActionPreference = 'Stop'
$runtime = Join-Path $Root 'runtime\llama-cpp'
$models = Join-Path $Root 'models'
$files = @()
if (Test-Path -LiteralPath $runtime) {
  $files = @(Get-ChildItem -LiteralPath $runtime -File -Recurse | Where-Object {$_.Name -eq 'llama-server.exe' -or $_.Extension -eq '.dll'} | ForEach-Object {
    $magic = $null
    if ($_.Length -ge 2 -and $_.Extension -eq '.exe') { $s = [IO.File]::OpenRead($_.FullName); try { $magic = ($s.ReadByte() -eq 77 -and $s.ReadByte() -eq 90) } finally { $s.Dispose() } }
    [pscustomobject]@{path=$_.FullName; bytes=$_.Length; sha256=(Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash; pe_magic=$magic; zero_bytes=($_.Length -eq 0)}
  })
}
$modelFiles = @(); if (Test-Path -LiteralPath $models) { $modelFiles = @(Get-ChildItem -LiteralPath $models -File | Select-Object Name,Length) }
$gpu = $null; if (Get-Command nvidia-smi -ErrorAction SilentlyContinue) { $gpu = (& nvidia-smi --query-gpu=name,driver_version,memory.total,memory.free --format=csv,noheader 2>&1 | Out-String).Trim() }
[pscustomobject]@{root=$Root; runtime_files=$files; models=$modelFiles; gpu=$gpu; note='Inventory only; nonzero size and MZ header do not establish executable health or trust.'} | ConvertTo-Json -Depth 6
