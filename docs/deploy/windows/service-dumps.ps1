# Run with 64-bit PowerShell. Default mode only reads local evidence.
[CmdletBinding(SupportsShouldProcess)]
param(
    [switch]$Enable,
    [ValidateSet('Mini', 'Full')][string]$Type = 'Mini',
    [ValidateRange(1, 100)][int]$Count = 5,
    [string]$Folder = 'C:\service-watch\dumps',
    [ValidateRange(1, 720)][int]$Hours = 24,
    [string[]]$Images = @('AccountServerD.exe','CenterServerD.exe','DBAgentD.exe',
                          'GameServerD.exe','SnsServerD.exe','GatewayD.exe','LoginServerD.exe')
)
$ErrorActionPreference = 'Stop'
foreach ($image in $Images) {
    if ($image -notmatch '^[a-z0-9_.-]+\.exe$') { throw "Expected executable basename: $image" }
}
if ($env:OS -ne 'Windows_NT' -or ![Environment]::Is64BitProcess) {
    throw 'Use 64-bit Windows PowerShell.'
}
$base = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps'
if ($Enable) {
    if ($Folder -notmatch '^[a-z]:\\' -or !(Test-Path -LiteralPath $Folder -PathType Container)) {
        throw 'Provide an existing local directory with restricted ACLs.'
    }
    $kind = if ($Type -eq 'Full') { 2 } else { 1 }
    $pending = @()
    foreach ($image in ($Images | Sort-Object -Unique)) {
        $key = Join-Path $base $image
        if (Test-Path -LiteralPath $key) {
            $current = Get-ItemProperty -LiteralPath $key
            if ($current.DumpFolder -ne $Folder -or $current.DumpType -ne $kind -or $current.DumpCount -ne $Count) {
                throw "Conflicting WER settings at $key. Review before changing."
            }
        } else { $pending += $key }
    }
    foreach ($key in $pending) {
        if ($PSCmdlet.ShouldProcess($key, "Enable $Type dumps in $Folder (count $Count)")) {
            if (!(Test-Path -LiteralPath $base)) { New-Item -Path $base | Out-Null }
            New-Item -Path $key | Out-Null
            New-ItemProperty -Path $key -Name DumpFolder -PropertyType ExpandString -Value $Folder | Out-Null
            New-ItemProperty -Path $key -Name DumpCount -PropertyType DWord -Value $Count | Out-Null
            New-ItemProperty -Path $key -Name DumpType -PropertyType DWord -Value $kind | Out-Null
            Get-ItemProperty -LiteralPath $key | Select-Object PSChildName,DumpFolder,DumpType,DumpCount
        }
    }
    return
}

$since = (Get-Date).AddHours(-$Hours)
try {
    Get-WinEvent -FilterHashtable @{LogName='Application'; ProviderName='Application Error'; Id=1000; StartTime=$since} |
        ForEach-Object {
            $fields = @{}
            foreach ($item in ([xml]$_.ToXml()).Event.EventData.Data) {
                if ($item.Name) { $fields[$item.Name] = $item.InnerText }
            }
            if ($Images -contains $fields.AppName) {
                $processId = $fields.ProcessId
                if ($processId -match "^0x[0-9a-f]+$") { $processId = [Convert]::ToUInt32($processId, 16) }
                [pscustomobject]@{
                    Kind='Exception'; At=$_.TimeCreated.ToString('o'); RecordId=$_.RecordId
                    Image=$fields.AppName; Path=$fields.AppPath; ProcessId=$processId
                    Version=$fields.AppVersion; Module=$fields.ModuleName; ModuleVersion=$fields.ModuleVersion
                    ExceptionCode=$fields.ExceptionCode; Offset=$fields.FaultingOffset
                } | ConvertTo-Json -Compress
            }
        }
} catch {
    if ($_.FullyQualifiedErrorId -notlike 'NoMatchingEventsFound*') { throw }
}
if (Test-Path -LiteralPath $Folder -PathType Container) {
    Get-ChildItem -LiteralPath $Folder -File -Filter '*.dmp' | ForEach-Object {
        if ($_.LastWriteTime -ge $since -and $_.Name -match '^(.+\.exe)\.(\d+)\.dmp$' -and $Images -contains $Matches[1]) {
            [pscustomobject]@{
                Kind='Dump'; At=$_.LastWriteTime.ToString('o'); Image=$Matches[1]
                ProcessId=[uint32]$Matches[2]; Path=$_.FullName; Bytes=$_.Length
            } | ConvertTo-Json -Compress
        }
    }
}
