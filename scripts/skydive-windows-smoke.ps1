param(
    [Parameter(Mandatory)]
    [string] $Executable,
    [Parameter(Mandatory)]
    [string] $Report,
    [int] $TimeoutSeconds = 25,
    [string] $CloseWindowTitle = "NeuroNest"
)

$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class SkydiveSmokeWindow {
    private delegate bool WindowCallback(IntPtr hwnd, IntPtr parameter);
    [DllImport("user32.dll")]
    private static extern bool EnumWindows(WindowCallback callback, IntPtr parameter);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int GetWindowText(IntPtr hwnd, StringBuilder title, int length);
    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr hwnd, uint msg, UIntPtr wParam, IntPtr lParam);
    public static IntPtr Find(uint pid, string title) {
        IntPtr result = IntPtr.Zero;
        EnumWindows((hwnd, parameter) => {
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner != pid) return true;
            var caption = new StringBuilder(256);
            GetWindowText(hwnd, caption, caption.Capacity);
            if (!String.Equals(caption.ToString(), title, StringComparison.Ordinal)) return true;
            result = hwnd;
            return false;
        }, IntPtr.Zero);
        return result;
    }
}
"@
$exe = (Resolve-Path -LiteralPath $Executable).Path
$reportPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Report)
if (Get-Process neuronest -ErrorAction SilentlyContinue) {
    throw 'Close the running NeuroNest instance before measuring startup.'
}
$parent = Split-Path -Parent $reportPath
New-Item -ItemType Directory -Force -Path $parent | Out-Null
$runDirectory = Join-Path $parent ('smoke-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $runDirectory | Out-Null
$info = [System.Diagnostics.ProcessStartInfo]::new($exe)
$info.UseShellExecute = $false
$info.EnvironmentVariables['NEURONEST_DATA_DIR'] = Join-Path $runDirectory 'data'
$info.EnvironmentVariables['WEBVIEW2_USER_DATA_FOLDER'] = Join-Path $runDirectory 'webview'
$sha = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
$started = [System.Diagnostics.Stopwatch]::StartNew()
$process = [System.Diagnostics.Process]::Start($info)
$result = [ordered]@{
    schema_version = 1
    workload = 'isolated_windows_startup'
    executable_sha256 = $sha
    window_ready = $false
    window_ready_ms = $null
    window_title = $null
    native_working_set_bytes = $null
    close_window_title = $CloseWindowTitle
    close_requested = $false
    graceful_exit = $false
    data_directory = $runDirectory
}
try {
    while ($started.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $process.Refresh()
        if ($process.HasExited) { break }
        if ([SkydiveSmokeWindow]::Find($process.Id, "NeuroNest") -ne [IntPtr]::Zero -and
            [SkydiveSmokeWindow]::Find($process.Id, "NeuroNest Assistant") -ne [IntPtr]::Zero) {
            $result.window_ready = $true
            $result.window_ready_ms = $started.ElapsedMilliseconds
            $result.window_title = $process.MainWindowTitle
            $result.native_working_set_bytes = $process.WorkingSet64
            break
        }
        Start-Sleep -Milliseconds 50
    }
    if ($result.window_ready) {
        Start-Sleep -Seconds 2
        $process.Refresh()
        if (!$process.HasExited) {
            $hwnd = [SkydiveSmokeWindow]::Find($process.Id, $CloseWindowTitle)
            if ($hwnd -ne [IntPtr]::Zero) {
                $result.close_requested = [SkydiveSmokeWindow]::PostMessage($hwnd, 0x0010, [UIntPtr]::Zero, [IntPtr]::Zero)
            }
            if ($result.close_requested) {
                $result.graceful_exit = $process.WaitForExit(12000)
            }
        }
    }
} finally {
    if (!$process.HasExited) {
        # Terminate only the exact process created by this harness.
        $process.Kill()
        $process.WaitForExit()
    }
    $result | ConvertTo-Json | Set-Content -LiteralPath $reportPath -Encoding UTF8
    $process.Dispose()
}
if (!$result.window_ready -or !$result.graceful_exit) {
    throw "Smoke test did not pass. See $reportPath"
}
