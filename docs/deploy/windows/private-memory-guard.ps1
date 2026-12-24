# Windows PowerShell 5.1 x64. PrintCheck and Preview never dump or restart.
[CmdletBinding()]
param(
    [ValidateSet('PrintCheck','Preview','Install','Run','Remove')][string]$Mode='Preview',
    [Parameter(Mandatory)][ValidateSet('gs','sns')][string]$Target,
    [string]$ImagePath,
    [ValidateRange(1,1048576)][int]$AlertMiB,
    [ValidateRange(1,1048576)][int]$DumpMiB,
    [ValidatePattern('^([01][0-9]|2[0-3]):[0-5][0-9]$')][string]$RecycleAt='04:30',
    [string]$Root='C:\service-watch\guard',
    [string]$ProcDump='C:\service-watch\tools\procdump64.exe'
)
$ErrorActionPreference='Stop'
$Target=$Target.ToLowerInvariant()
$taskName="ServiceWatch-PrivateBytes-$Target"
$agent='http://127.0.0.1:9170'

function Get-GuardPlan([datetime]$Now,[datetime]$Started,[long]$Bytes,[bool]$Captured,[string]$LastDay) {
    $minute=[timespan]::ParseExact($RecycleAt,'hh\:mm',[Globalization.CultureInfo]::InvariantCulture)
    $elapsed=($Now.TimeOfDay-$minute).TotalMinutes
    [pscustomobject]@{
        Dump=(!$Captured -and $Bytes -ge ([long]$DumpMiB * 1MB))
        Recycle=($elapsed -ge 0 -and $elapsed -lt 5 -and $LastDay -ne $Now.ToString('yyyyMMdd') -and
            ($Now.ToUniversalTime()-$Started.ToUniversalTime()).TotalMinutes -ge 15)
    }
}

function Invoke-Agent([string]$Path,[string]$Method='GET') {
    $response=Invoke-WebRequest -UseBasicParsing -Uri "$agent$Path" -Method $Method -Headers $headers -TimeoutSec 8 -MaximumRedirection 0
    if ($Method -eq 'POST') {
        if ($response.StatusCode -ne 202) { throw 'Restart request not accepted' }
    } else { $response.Content | ConvertFrom-Json }
}

function Get-Instance {
    $overview=Invoke-Agent '/v1/overview'
    $stats=$overview.metrics.collection
    if (!$stats -or $stats.stale -or $stats.unavailable -or !$overview.status.ready) { throw 'Agent snapshot unavailable' }
    $service=@($overview.status.targets | Where-Object { $_.name -ceq $Target -and $_.mode -eq 'supervise' })
    if ($service.Count -ne 1 -or !$service[0].identity -or $service[0].service.stopping) { throw 'No unique supervised instance' }
    $id=$service[0].identity
    $parents=@($overview.processes | Where-Object { $_.identity.pid -eq $id.pid -and
        [Math]::Abs([long]$_.identity.start_time - [long]$id.start_time) -le 2 })
    if ($parents.Count -ne 1) { throw 'Wrapper identity unavailable' }
    $parent=$parents[0]
    $matchesFound=@((@($parent)+@($parent.children)) | Where-Object { $_.name -ieq $image })
    if ($matchesFound.Count -ne 1) { throw 'Missing or ambiguous executable' }
    $actual=$matchesFound[0].identity
    $process=Get-Process -Id $actual.pid
    $start=([datetimeoffset]$process.StartTime).ToUnixTimeSeconds()
    if ($start -ne $actual.start_time -or $process.Path -ine $ImagePath) { throw 'Process identity or path changed' }
    if ($actual.pid -ne $id.pid) {
        $wrapper=Get-Process -Id $id.pid
        $child=Get-CimInstance Win32_Process -Filter "ProcessId=$($actual.pid)"
        if ($wrapper.ProcessName -ine 'cmd' -or ([datetimeoffset]$wrapper.StartTime).ToUnixTimeSeconds() -ne $parent.identity.start_time -or
            $child.ParentProcessId -ne $id.pid) { throw 'Child no longer belongs to this launcher' }
    }
    $process.Refresh()
    if ($process.HasExited -or $process.PrivateMemorySize64 -le 0) { throw 'Private Bytes unavailable' }
    [pscustomobject]@{ Process=$process; Key="$($actual.pid)-$start"; RootId=$id.pid; RootStart=$id.start_time
        Bytes=[long]$process.PrivateMemorySize64; Running=($service[0].recovery -eq 'running') }
}

function Write-GuardLog([string]$Event,[string]$Detail='') {
    $log=Join-Path $dir 'history.jsonl'
    if ((Test-Path -LiteralPath $log) -and (Get-Item -LiteralPath $log).Length -ge 10MB) {
        Move-Item -LiteralPath $log -Destination "$log.1" -Force
    }
    [ordered]@{ at=(Get-Date).ToUniversalTime().ToString('o'); target=$Target; instance=$instance.Key
        private_bytes=$instance.Bytes; event=$Event; detail=$Detail } |
        ConvertTo-Json -Compress | Add-Content -LiteralPath $log -Encoding UTF8
}

function Test-DumpTool {
    $signature=Get-AuthenticodeSignature -LiteralPath $ProcDump
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
        throw 'Expected Microsoft-signed ProcDump'
    }
}

if ($Mode -eq 'Remove') {
    Unregister-ScheduledTask -TaskName $taskName -Confirm:$false
    return
}
if (!$ImagePath -or $ImagePath -notmatch '^[a-z]:\\' -or !$AlertMiB) { throw 'Specify absolute ImagePath and AlertMiB' }
$image = ($ImagePath -split '\\')[-1]
if ($image -notin @('GameServerD.exe','SnsServerD.exe') -or ($Target -eq 'gs' -and $image -ine 'GameServerD.exe')) {
    throw 'Expected GameServerD.exe or SnsServerD.exe for sns'
}
if ($Mode -eq 'PrintCheck') {
@"
[[check]]
name = "$Target-private"
kind = "process"
process = "$Target"
image = "$image"
private_bytes_threshold_mib = $AlertMiB
interval = "10s"
timeout = "2s"
"@
    return
}
if ($env:OS -ne 'Windows_NT' -or ![Environment]::Is64BitProcess) { throw 'Requires x64 Windows PowerShell' }
if (!$DumpMiB -or $DumpMiB -lt $AlertMiB) { throw 'Specify DumpMiB >= AlertMiB' }
foreach ($path in @($Root,$ProcDump,$ImagePath,$PSCommandPath)) {
    if ($path -notmatch '^[a-z]:\\' -or $path -match '["\r\n]' -or $path.EndsWith('\')) { throw 'Use absolute local paths without trailing slashes' }
}
$headers=@{}
$credentialPath=Join-Path $Root 'agent-token.txt'
if (Test-Path -LiteralPath $credentialPath) {
    $headers.Authorization='Bearer '+(Get-Content -LiteralPath $credentialPath -Raw).Trim()
}
$cfg=Invoke-Agent '/v1/config'
$check=@($cfg.check | Where-Object { $_.name -ceq "$Target-private" -and $_.kind -eq 'process' -and
    $_.process -ceq $Target -and $_.image -ieq $image -and $_.private_bytes_threshold_mib -eq $AlertMiB })
if ($check.Count -ne 1 -or $cfg.alert.webhook_format -ne 'feishu' -or !$cfg.alert.webhook_url) {
    throw 'Check effective process threshold, image and Feishu configuration'
}
$dir=Join-Path $Root $Target
if (!(Test-Path -LiteralPath $dir -PathType Container)) { throw "Prepare a restricted dump directory: $dir" }
$instance=Get-Instance
if ($Mode -eq 'Install') {
    Test-DumpTool
    if (Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue) { throw 'Remove existing task before replacing it' }
    $arguments='-NoProfile -NonInteractive -File "{0}" -Mode Run -Target {1} -ImagePath "{2}" -AlertMiB {3} -DumpMiB {4} -Root "{5}" -ProcDump "{6}" -RecycleAt {7}' -f $PSCommandPath,$Target,$ImagePath,$AlertMiB,$DumpMiB,$Root,$ProcDump,$RecycleAt
    $action=New-ScheduledTaskAction -Execute "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -Argument $arguments
    $trigger=New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(1) -RepetitionInterval (New-TimeSpan -Minutes 1)
    $principal=New-ScheduledTaskPrincipal -UserId ([Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType S4U -RunLevel Highest
    $settings=New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit (New-TimeSpan -Minutes 20) -StartWhenAvailable
    Register-ScheduledTask -TaskName $taskName -Action $action -Trigger $trigger -Settings $settings -Principal $principal
    return
}
$dump=Join-Path $dir "$Target-$($instance.Key).dmp"
$marker=Join-Path $dir 'last-recycle.txt'
$lastDay=if (Test-Path -LiteralPath $marker) { Get-Content -LiteralPath $marker -First 1 }
$dumpMarker=Join-Path $dir 'last-dump.txt'
$captured=(Test-Path -LiteralPath $dump) -or ((Test-Path -LiteralPath $dumpMarker) -and
    (Get-Content -LiteralPath $dumpMarker -First 1) -eq $instance.Key)
$plan=Get-GuardPlan (Get-Date) $instance.Process.StartTime $instance.Bytes $captured $lastDay
if ($Mode -eq 'Preview') {
    Test-DumpTool
    [pscustomobject]@{ Target=$Target; Instance=$instance.Key; PrivateBytes=$instance.Bytes; Dump=$plan.Dump; Recycle=($plan.Recycle -and $instance.Running); RecycleAt=$RecycleAt }
    return
}
Write-GuardLog 'sample'
if ($plan.Dump) {
    $partial=Join-Path $dir "$Target-$($instance.Key)-partial.dmp"
    $drive=[System.IO.DriveInfo]::new([IO.Path]::GetPathRoot($dir))
    $count=@(Get-ChildItem -LiteralPath $dir -File -Filter '*.dmp').Count
    $attempt=Join-Path $dir 'dump-attempt.txt'
    if ((Test-Path -LiteralPath $attempt) -and ((Get-Date) - (Get-Item -LiteralPath $attempt).LastWriteTime).TotalMinutes -lt 30) {
        Write-GuardLog 'dump_skipped' '30 minute cooldown'
    } elseif ($count -ge 3 -or $drive.AvailableFreeSpace -lt (2*$instance.Bytes+5GB)) {
        Write-GuardLog 'dump_skipped' 'retention limit or disk reserve'
    } else {
        try {
            Test-DumpTool
            $live=Get-Instance
            if ($live.Key -ne $instance.Key -or $live.Bytes -lt ([long]$DumpMiB*1MB)) { throw 'Target changed or below dump threshold' }
            if (Test-Path -LiteralPath $partial) { throw 'Inspect prior incomplete dump before retrying' }
            Set-Content -LiteralPath $attempt -Value $instance.Key -Encoding Ascii
            # ProcDump must have been initialized by the task account.
            & $ProcDump -ma $live.Process.Id $partial
            if ($LASTEXITCODE -ne 0 -or (Get-Item -LiteralPath $partial).Length -le 0) { throw 'ProcDump did not complete' }
            Move-Item -LiteralPath $partial -Destination $dump
            Set-Content -LiteralPath $dumpMarker -Value $instance.Key -Encoding Ascii
            Write-GuardLog 'dump_saved' $dump
        } catch { Write-GuardLog 'dump_failed' $_.Exception.Message; Write-Warning $_.Exception.Message }
    }
}
if ($plan.Recycle -and $instance.Running) {
    $live=Get-Instance
    $now=Get-Date
    if ($live.Key -ne $instance.Key -or $live.RootId -ne $instance.RootId -or $live.RootStart -ne $instance.RootStart -or
        !$live.Running -or !(Get-GuardPlan $now $live.Process.StartTime $live.Bytes $true $lastDay).Recycle) { return }
    # Claim the date before POST. An ambiguous timeout must not enqueue twice.
    Set-Content -LiteralPath $marker -Value $now.ToString('yyyyMMdd') -Encoding Ascii
    Write-GuardLog 'restart_requested'
    Invoke-Agent "/v1/restart/$Target" 'POST'
    Write-GuardLog 'restart_accepted'
    for ($i=0; $i -lt 30; $i++) {
        Start-Sleep -Seconds 3
        try { $next=Get-Instance } catch { continue }
        if ($next.Running -and $next.Key -ne $instance.Key -and
            ($next.RootId -ne $instance.RootId -or $next.RootStart -ne $instance.RootStart)) {
            Write-GuardLog 'restart_verified' $next.Key
            return
        }
    }
    Write-GuardLog 'restart_unconfirmed'
    throw 'Restart accepted but new instance not confirmed'
}
