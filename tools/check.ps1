# Runs every StackCheck check on this computer.
#
#   powershell -ExecutionPolicy Bypass -File tools\check.ps1
#   powershell -ExecutionPolicy Bypass -File tools\check.ps1 -Quick   (no outside tools)
#
# The first full run installs Puncover 0.8.0 into .tools, inside this project.
param([switch]$Quick)

$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
}

function Invoke-Step([string]$Name, [scriptblock]$Command) {
    Write-Host "== $Name" -ForegroundColor Cyan
    & $Command
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED: $Name" -ForegroundColor Red
        exit 1
    }
}

Invoke-Step 'Format' { cargo fmt --check }
Invoke-Step 'Lint' { cargo clippy --locked --all-targets -- -D warnings }
Invoke-Step 'Tests' { cargo test --locked --quiet }
if ($Quick) {
    Write-Host 'Quick checks passed.' -ForegroundColor Green
    exit 0
}

if (-not $env:STACKCHECK_PUNCOVER) {
    $puncover = Join-Path (Get-Location) '.tools\puncover\Scripts\puncover.exe'
    if (-not (Test-Path $puncover)) {
        Invoke-Step 'Create .tools\puncover' { python -m venv .tools\puncover }
        Invoke-Step 'Install Puncover 0.8.0' {
            .tools\puncover\Scripts\python -m pip install --quiet --disable-pip-version-check puncover==0.8.0
        }
    }
    $env:STACKCHECK_PUNCOVER = $puncover
}

if (-not $env:STACKCHECK_GCC_PREFIX -and -not (Get-Command arm-none-eabi-gcc -ErrorAction SilentlyContinue)) {
    # The Arduino Teensy package includes a complete ARM GCC.
    $teensy = Join-Path $env:LOCALAPPDATA 'Arduino15\packages\teensy\tools\teensy-compile\*\arm\bin\arm-none-eabi-gcc.exe'
    $gcc = Get-ChildItem $teensy -ErrorAction SilentlyContinue | Select-Object -Last 1
    if (-not $gcc) {
        Write-Host 'No ARM GCC found. Install the Arm GNU Toolchain or set STACKCHECK_GCC_PREFIX.' -ForegroundColor Red
        exit 1
    }
    $env:STACKCHECK_GCC_PREFIX = $gcc.FullName -replace 'gcc\.exe$', ''
}

Invoke-Step 'Real compiler, Puncover and public firmware' {
    cargo test --locked --quiet --test external -- --ignored
}

# Compares every page and report of the Rust port with the original.
$python = Join-Path (Split-Path $env:STACKCHECK_PUNCOVER) 'python.exe'
Invoke-Step 'Build puncover-rs' { cargo build --locked --quiet --release }
$port = Join-Path (Get-Location) 'target\release\puncover-rs.exe'
$jobs = @(
    @('examples\build\name-collision\normal.elf', '--su', 'examples\build\name-collision'),
    @('examples\build\same-file-name\firmware.elf', '--su', 'examples\build\same-file-name'),
    @('examples\build\dropped-callee\firmware.elf', '--su', 'examples\build\dropped-callee', '--posix')
)
# The public firmware that the previous step downloaded.
foreach ($elf in Get-ChildItem target\tmp\*.elf -ErrorAction SilentlyContinue) {
    $jobs += , @($elf.FullName, '--posix', '--every', '5')
}
foreach ($job in $jobs) {
    Invoke-Step "Same as Puncover 0.8.0: $(Split-Path $job[0] -Leaf)" {
        & $python tools\parity.py $port $env:STACKCHECK_GCC_PREFIX @job
    }
}
Write-Host 'All checks passed.' -ForegroundColor Green
