#requires -Version 7
<#
Installs a built setup program silently, checks what it put where, uninstalls it
and checks that it has gone. The release workflows run this on a clean machine.

It really installs and removes Vitrine, so on your own computer it would replace
and then remove your installed copy. It therefore needs -Force outside CI.
#>
param(
    [Parameter(Mandatory)][string]$Setup,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
if (-not $env:CI -and -not $Force) {
    throw 'This installs and then uninstalls Vitrine. Pass -Force to do that on this computer.'
}

$folder = Join-Path $env:LOCALAPPDATA 'Programs\Vitrine'
$exe = Join-Path $folder 'vitrine.exe'
$startMenu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Vitrine.lnk'
$startup = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Startup\Vitrine.lnk'

function Invoke-Quietly([string]$program, [string[]]$more = @()) {
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') + $more
    $process = Start-Process $program -ArgumentList $arguments -PassThru -Wait
    if ($process.ExitCode -ne 0) { throw "$program failed with code $($process.ExitCode)" }
}

function Assert-There([string]$path) {
    if (-not (Test-Path $path)) { throw "missing: $path" }
}

Invoke-Quietly (Resolve-Path $Setup) @('/TASKS=startup')
foreach ($path in $exe, $startMenu, $startup) { Assert-There $path }
"Installed $((Get-Item $exe).VersionInfo.FileVersion) to $folder"

Invoke-Quietly (Join-Path $folder 'unins000.exe')
# The uninstaller finishes from a copy of itself, a moment after it returns.
$left = @($exe, $startMenu, $startup)
foreach ($try in 1..60) {
    $left = @($left | Where-Object { Test-Path $_ })
    if (-not $left) { break }
    Start-Sleep -Milliseconds 500
}
if ($left) { throw "still there after uninstalling: $($left -join ', ')" }
'Uninstalled cleanly'
