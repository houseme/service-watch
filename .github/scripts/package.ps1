# Stage only the requested release binaries. Run from the repository root.
param(
    [Parameter(Mandatory)][string]$Target,
    [Parameter(Mandatory)][string]$Version,
    [ValidateSet('both','bundle','split','monitor-agent','monitor-server','monitor-updater','monitorctl')]
    [string]$Package = 'both',
    [string]$Bin = "target/$Target/release",
    [string]$Output = 'dist'
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($Target -notmatch '^(x86_64|aarch64)-(unknown-linux-gnu|apple-darwin|pc-windows-msvc)$' -or
    $Version -notmatch '^\d+\.\d+\.\d+([+-][0-9A-Za-z.-]+)?$') { throw 'Invalid package target or version' }
$windows = $Target -like '*-windows-*'
$linux = $Target -like '*-linux-*'
$ext = if ($windows) { '.exe' } else { '' }
$components = 'monitor-agent','monitor-server','monitor-updater','monitorctl'
$archives = switch ($Package) {
    'both'   { 'service-watch'; $components }
    'bundle' { 'service-watch' }
    'split'  { $components }
    default  { $Package }
}
# A fresh output directory prevents stale packages from entering an upload.
New-Item -ItemType Directory -Path $Output | Out-Null
$Output = (Resolve-Path $Output).Path
$stage = [System.IO.Directory]::CreateTempSubdirectory("service-watch-")
try {
    foreach ($component in $archives) {
        $name = "$component-$Version-$Target"
        $dir = Join-Path $stage.FullName $name
        New-Item -ItemType Directory -Path $dir | Out-Null
        Copy-Item LICENSE $dir
        $members = if ($component -eq 'service-watch') { $components } else { $component }
        foreach ($member in $members) {
            $exe = "$member$ext"
            Copy-Item -LiteralPath (Join-Path $Bin $exe) $dir
            switch ($member) {
                'monitor-agent' {
                    Copy-Item config/config.example.toml $dir
                    if ($windows) {
                        Copy-Item docs/deploy/windows/install-service.ps1,config/windows.server.example.toml $dir
                    }
                }
                'monitor-server' { Copy-Item config/server.example.toml,docs/FLEET.md $dir }
                'monitor-updater' { Copy-Item config/updater.example.toml,docs/UPDATER.md $dir }
                'monitorctl' { Copy-Item docs/USAGE.md $dir }
            }
            if ($member -ne 'monitorctl' -and ($linux -or (!$windows -and $member -eq 'monitor-agent'))) {
                $deploy = New-Item -ItemType Directory -Path "$dir/deploy" -Force
                if ($linux) {
                    $unit = if ($member -eq 'monitor-agent') { 'service-watch' } else { $member }
                    Copy-Item "docs/deploy/systemd/$unit.service" $deploy
                } else {
                    Copy-Item docs/deploy/launchd/com.houseme.service-watch.plist $deploy
                }
            }
        }
        if ($windows) {
            $archive = "$Output/$name.zip"
            Compress-Archive -LiteralPath $dir -DestinationPath $archive
            Expand-Archive -LiteralPath $archive -DestinationPath "$($stage.FullName)/check-$component"
        } else {
            $archive = "$Output/$name.tar.gz"
            $env:COPYFILE_DISABLE = '1'
            tar -czf $archive -C $stage.FullName $name
            New-Item -ItemType Directory -Path "$($stage.FullName)/check-$component" | Out-Null
            tar -xzf $archive -C "$($stage.FullName)/check-$component"
        }
        foreach ($member in $components) {
            $file = "$($stage.FullName)/check-$component/$name/$member$ext"
            if ((Test-Path -LiteralPath $file -PathType Leaf) -ne ($members -contains $member)) {
                throw "Unexpected package contents for $file"
            }
            if ($members -contains $member) {
                if ((Get-FileHash $file).Hash -ne (Get-FileHash "$Bin/$member$ext").Hash) {
                    throw "Binary mismatch for $file"
                }
            }
        }
        $digest = (Get-FileHash $archive -Algorithm SHA256).Hash.ToLowerInvariant()
        "$digest  $(Split-Path $archive -Leaf)" | Add-Content "$Output/SHA256SUMS-$Target" -Encoding ascii
    }
} finally {
    Remove-Item -LiteralPath $stage.FullName -Recurse -Force
}
