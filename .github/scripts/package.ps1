# Stage only the requested release binaries. Run from the repository root.
param(
    [Parameter(Mandatory)][string]$Target,
    [Parameter(Mandatory)][string]$Version,
    [ValidateSet('both','bundle','split','monitor-agent','monitor-server','monitor-desktop','monitor-updater','monitorctl')]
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
$mac = $Target -like '*-apple-darwin'
$ext = if ($windows) { '.exe' } else { '' }
$components = 'monitor-agent','monitor-server','monitor-desktop','monitor-updater','monitorctl'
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
        Copy-Item LICENSE,docs/TLS.md $dir
        $members = if ($component -eq 'service-watch') { $components } else { $component }
        foreach ($member in $members) {
            $exe = "$member$ext"
            if ($member -eq 'monitor-desktop') {
                # The bundle already contains FLEET.md from monitor-server.
                if ($component -eq 'monitor-desktop') { Copy-Item docs/FLEET.md $dir }
                if ($mac) {
                    bash scripts/package-desktop-macos.sh --stage "$Bin/$exe" $Version "$dir/Service Watch.app"
                } else {
                    Copy-Item "$Bin/$exe" $dir
                }
                continue
            }
            Copy-Item -LiteralPath (Join-Path $Bin $exe) $dir
            switch ($member) {
                'monitor-agent' {
                    Copy-Item config/config.example.toml,config/agent.observe.toml,docs/DIAGNOSTICS.md,docs/OPERATIONS.md $dir
                    if ($windows) {
                        Copy-Item docs/deploy/windows/start-service.cmd $dir
                        Copy-Item docs/deploy/windows/install-service.ps1,docs/deploy/windows/private-memory-guard.ps1,docs/deploy/windows/service-dumps.ps1,config/windows.server.example.toml $dir
                    }
                }
                'monitor-server' {
                    Copy-Item config/server.example.toml,docs/FLEET.md,docs/PILOT.md,docs/OPERATIONS.md $dir
                    if ($component -eq 'monitor-server') { Copy-Item docs/DIAGNOSTICS.md $dir }
                }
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
        $unpacked = "$($stage.FullName)/check-$component/$name"
        if ($windows -and ($members -contains 'monitor-agent')) {
            if ((Get-FileHash "$unpacked/start-service.cmd").Hash -ne (Get-FileHash 'docs/deploy/windows/start-service.cmd').Hash) {
                throw "Windows launcher mismatch in $component"
            }
        }
        foreach ($member in $components) {
            $relative = "$member$ext"
            if ($mac -and $member -eq 'monitor-desktop') {
                $relative = 'Service Watch.app/Contents/MacOS/monitor-desktop'
            }
            if ($member -eq 'monitor-server' -and ($members -contains $member) -and
                !(Test-Path -LiteralPath "$unpacked/PILOT.md" -PathType Leaf)) {
                throw "Missing pilot guide in $component"
            }
            if ($member -eq 'monitor-agent' -and ($members -contains $member) -and
                (!(Test-Path -LiteralPath "$unpacked/agent.observe.toml" -PathType Leaf) -or
                 !(Test-Path -LiteralPath "$unpacked/DIAGNOSTICS.md" -PathType Leaf))) {
                throw "Missing diagnostic profile in $component"
            }
            $file = "$unpacked/$relative"
            if ((Test-Path -LiteralPath $file -PathType Leaf) -ne ($members -contains $member)) {
                throw "Unexpected package contents for $file"
            }
            if ($members -contains $member) {
                $original = "$Bin/$member$ext"
                if ($mac -and $member -eq 'monitor-desktop') {
                    # Signing changes the Mach-O file. Compare with the signed copy.
                    codesign --verify --strict "$unpacked/Service Watch.app"
                    $original = "$dir/$relative"
                }
                if ((Get-FileHash $file).Hash -ne (Get-FileHash $original).Hash) {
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
