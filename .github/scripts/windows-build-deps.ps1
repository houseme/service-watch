# Use the runner's tools when available; Chocolatey supplies any missing tools.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$missing = @('nasm', 'cmake' | Where-Object {
    -not (Get-Command "$_.exe" -CommandType Application -ErrorAction SilentlyContinue)
})
if ($missing.Count -eq 0) { return }

choco install -y --no-progress @missing

# Installers may update Windows PATH without updating the current job process.
$env:Path = (@(
    $env:Path
    [Environment]::GetEnvironmentVariable('Path', 'Machine')
    [Environment]::GetEnvironmentVariable('Path', 'User')
) | Where-Object { $_ }) -join ';'
foreach ($tool in $missing) {
    $command = Get-Command "$tool.exe" -CommandType Application -ErrorAction Stop
    [IO.Path]::GetDirectoryName($command.Source) | Add-Content -LiteralPath $env:GITHUB_PATH -Encoding utf8
}
