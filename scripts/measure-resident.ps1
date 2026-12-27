# Read-only sampler. Never starts or stops the application. Pipe to Export-Csv.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [ValidateRange(1, 2147483647)] [int] $ProcessId,
    [ValidateRange(1, 86400)] [int] $Samples = 60,
    [ValidateRange(1, 3600)] [int] $IntervalSeconds = 5
)
$ErrorActionPreference = 'Stop'
$target = Get-Process -Id $ProcessId
try {
    # Keep the original process handle so PID reuse cannot switch the sample set.
    $null = $target.Handle
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $previousTime = 0
    $previousCpu = 0
    for ($i = 0; $i -lt $Samples; $i++) {
        if ($i -gt 0) { Start-Sleep -Seconds $IntervalSeconds }
        $counter = Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$ProcessId"
        $target.Refresh()
        if ($target.HasExited -or $null -eq $counter) { throw 'Original process exited or counters unavailable.' }
        $time = $clock.Elapsed.TotalSeconds
        $cpu = $target.TotalProcessorTime.TotalSeconds
        [pscustomobject]@{
            TimestampUtc = [DateTime]::UtcNow.ToString('o')
            ProcessId = $ProcessId
            ProcessName = $target.ProcessName
            PrivateBytes = $counter.PrivateBytes
            PrivateWorkingSetBytes = $counter.WorkingSetPrivate
            Handles = $counter.HandleCount
            Threads = $counter.ThreadCount
            # One fully occupied logical processor = 100%; first sample has no delta.
            CpuCorePercent = if ($i -gt 0) { [Math]::Round(100 * ($cpu - $previousCpu) / ($time - $previousTime), 3) }
        }
        $previousTime = $time
        $previousCpu = $cpu
    }
} finally {
    $target.Dispose()
}
