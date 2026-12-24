# No access to a live Agent, Task Scheduler or ProcDump required.
$ErrorActionPreference='Stop'
$guard=Join-Path $PSScriptRoot '../docs/deploy/windows/private-memory-guard.ps1'
$template=. $guard -Mode PrintCheck -Target gs -ImagePath 'D:\server\GameServer201\GameServerD.exe' -AlertMiB 2048 -DumpMiB 3072
if (!$template.Contains('process = "gs"') -or !$template.Contains('private_bytes_threshold_mib = 2048')) { throw 'Bad gs profile' }
$sns=& $guard -Mode PrintCheck -Target sns -ImagePath 'D:\server\GameServer\SnsServerD.exe' -AlertMiB 1024
if (!$sns.Contains('image = "SnsServerD.exe"')) { throw 'Bad SNS image' }
$old=[datetime]'2026-01-01T01:00:00'
$at=[datetime]'2026-01-01T04:30:00'
$hit=Get-GuardPlan $at $old 3GB $false ''
if (!$hit.Dump -or !$hit.Recycle) { throw 'Watermark and scheduled recycling are independent' }
if ((Get-GuardPlan $at $old (3GB-1) $false '').Dump) { throw 'Below watermark' }
if ((Get-GuardPlan $at $old 4GB $true '').Dump) { throw 'Existing dump' }
if ((Get-GuardPlan $at $old 4GB $true '20260101').Recycle) { throw 'Repeat restart' }
if ((Get-GuardPlan $at $at.AddMinutes(-14) 4GB $true '').Recycle) { throw 'Young instance' }
foreach ($outside in @($at.AddSeconds(-1), $at.AddMinutes(5))) {
    if ((Get-GuardPlan $outside $old 4GB $false '').Recycle) { throw 'Outside window' }
}
if (!(Get-GuardPlan $at.AddMinutes(4) $old 1MB $false '').Recycle) { throw 'Missed daily recycle' }
'Private memory guard checks passed'

# Emulate a supervised Windows launcher and verify PID reuse and ambiguity fail closed.
$ImagePath='D:\server\GameServer201\GameServerD.exe'
$image='GameServerD.exe'
$Target='gs'
$started=[datetimeoffset]::FromUnixTimeSeconds(1700000000).LocalDateTime
$parent=[pscustomobject]@{identity=@{pid=100;start_time=1700000000};name='cmd.exe';children=@(
    [pscustomobject]@{identity=@{pid=101;start_time=1700000000};name=$image}
)}
function Invoke-Agent {
    [pscustomobject]@{
        metrics=@{collection=@{stale=$false;unavailable=$false}}
        status=@{ready=$true;targets=@(@{name='gs';mode='supervise';identity=$parent.identity;recovery='running'})}
        processes=@($parent)
    }
}
function Get-Process([int]$Id) {
    $mock=[pscustomobject]@{Id=$Id;StartTime=$started;Path=$ImagePath;ProcessName='cmd';PrivateMemorySize64=3GB;HasExited=$false}
    $mock | Add-Member ScriptMethod Refresh {}
    $mock
}
function Get-CimInstance { [pscustomobject]@{ParentProcessId=100} }
$found=Get-Instance
if ($found.Key -ne '101-1700000000' -or $found.Bytes -ne 3GB) { throw 'Wrong child process selected' }
$parent.children[0].identity.start_time++
$rejected=$false
try { Get-Instance } catch { $rejected=$_.Exception.Message -like '*identity or path*' }
if (!$rejected) { throw 'Reused PID accepted' }
$parent.children+=$parent.children[0]
$rejected=$false
try { Get-Instance } catch { $rejected=$_.Exception.Message -like '*ambiguous*' }
if (!$rejected) { throw 'Ambiguous image accepted' }
'Instance identity checks passed'
