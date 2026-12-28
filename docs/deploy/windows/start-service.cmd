@echo off
setlocal EnableExtensions EnableDelayedExpansion
set "result=1"
if not defined SW_SERVICE set "SW_SERVICE=service-watch"

rem Only ERROR_SERVICE_DOES_NOT_EXIST permits a separate console Agent.
"%SystemRoot%\System32\sc.exe" query "!SW_SERVICE!" >nul
if "!errorlevel!"=="1060" goto console
if errorlevel 1 (
    echo Cannot query the Windows service !SW_SERVICE!. Check your permissions.
    goto failed
)

"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command ^
    "$ErrorActionPreference = 'Stop';" ^
    "$service = Get-Service -Name ([WildcardPattern]::Escape($env:SW_SERVICE));" ^
    "if ($service.Status -eq 'Stopped') { $service.Start() };" ^
    "$service.WaitForStatus('Running', [TimeSpan]::FromSeconds(30));" ^
    "Write-Host $service.ServiceName 'is running.'"
if errorlevel 1 (
    echo Check service permissions and the installed Agent log.
    goto failed
)
exit /b 0

:console
setlocal DisableDelayedExpansion
pushd "%~dp0" || goto failed
call :run
set "result=%errorlevel%"
popd
if "%result%"=="0" exit /b 0
if "%result%"=="130" exit /b 130

:failed
if not defined CI pause
exit /b %result%

:run
if not exist ".\monitor-agent.exe" (
    echo Extract the complete Windows Agent or service-watch ZIP before starting.
    exit /b 1
)
set "config=config.toml"
if not exist "%config%" set "config=agent.observe.toml"
if not exist "%config%" (
    echo Missing config.toml or agent.observe.toml beside monitor-agent.exe.
    exit /b 1
)
".\monitor-agent.exe" --check-config "%config%"
if errorlevel 1 exit /b 1
if "%config%"=="agent.observe.toml" echo Local observation only. Open http://127.0.0.1:9170/ui
echo Starting the Agent with %config%. Press Ctrl+C to stop.
".\monitor-agent.exe" --config "%config%"
exit /b %errorlevel%
