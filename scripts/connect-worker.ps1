# Klaw remote worker (klaw-remote) one-click build & connect script (Windows PowerShell)
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts\connect-worker.ps1 [options]
#
# Options:
#   --server <URL>                 Coordinator server URL (default: http://127.0.0.1:18088)
#   --worker-id <ID>               Worker ID (default: machine hostname)
#   --gpu-backend <BACKEND>        GPU backend (auto|cuda|rocm|vulkan|wgpu|cpu, default: auto)
#   --config <worker.toml>         Path to worker.toml config file
#   --min-idle-vram-mb <MB>        Idle VRAM gate in MB
#   --heartbeat-sec <SEC>          Heartbeat interval in seconds
#   --once                         Send a single heartbeat and exit
#   --release                      Build & run Rust binary with --release
#   --dry-run                      Print planned command without building or running
#   -h, --help                     Show this help

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $Root

$ServerUrl = "http://127.0.0.1:18088"
$ServerSet = $false
$WorkerId = $env:COMPUTERNAME
if ([string]::IsNullOrWhiteSpace($WorkerId)) {
    $WorkerId = [System.Net.Dns]::GetHostName()
}
if ([string]::IsNullOrWhiteSpace($WorkerId)) {
    $WorkerId = "worker-node-01"
}
$WorkerIdSet = $false
$GpuBackend = "auto"
$GpuBackendSet = $false
$ConfigFile = $null
$MinIdleVramMb = $null
$HeartbeatSec = $null
$OnceMode = $false
$ReleaseMode = $false
$DryRun = $false

function Show-Usage {
    @"
Usage:
  powershell -ExecutionPolicy Bypass -File scripts\connect-worker.ps1 [options]

Options:
  --server <URL>                 Coordinator server URL (default: http://127.0.0.1:18088)
  --worker-id <ID>               Worker ID (default: machine hostname)
  --gpu-backend <BACKEND>        GPU backend (auto|cuda|rocm|vulkan|wgpu|cpu, default: auto)
  --config <worker.toml>         Path to worker.toml config file
  --min-idle-vram-mb <MB>        Idle VRAM gate in MB
  --heartbeat-sec <SEC>          Heartbeat interval in seconds
  --once                         Send a single heartbeat and exit
  --release                      Build & run Rust binary with --release
  --dry-run                      Print planned command without building or running
  -h, --help                     Show this help
"@
}

$i = 0
while ($i -lt $args.Count) {
    $arg = [string]$args[$i]
    switch -Regex ($arg.ToLowerInvariant()) {
        "^(--server|--serve-url|-server|-serveurl)$" {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $ServerUrl = [string]$args[$i + 1]
            $ServerSet = $true
            $i += 2
        }
        "^(--worker-id|-workerid)$" {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $WorkerId = [string]$args[$i + 1]
            $WorkerIdSet = $true
            $i += 2
        }
        "^(--gpu-backend|-gpubackend)$" {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $GpuBackend = ([string]$args[$i + 1]).ToLowerInvariant()
            $GpuBackendSet = $true
            $i += 2
        }
        "^(--config|-config)$" {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $ConfigFile = [string]$args[$i + 1]
            $i += 2
        }
        "^(--min-idle-vram-mb|-minidlevrammb)$" {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $MinIdleVramMb = [string]$args[$i + 1]
            $i += 2
        }
        "^(--heartbeat-sec|--heartbeat-interval-sec|-heartbeatsec|-heartbeatintervalsec)$" {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $HeartbeatSec = [string]$args[$i + 1]
            $i += 2
        }
        "^(--once|-once)$" {
            $OnceMode = $true
            $i += 1
        }
        "^(--release|-release)$" {
            $ReleaseMode = $true
            $i += 1
        }
        "^(--dry-run|-dryrun)$" {
            $DryRun = $true
            $i += 1
        }
        "^(-h|--help|-help)$" {
            Show-Usage
            exit 0
        }
        default {
            Write-Error "Unknown option: $arg"
            Show-Usage
            exit 2
        }
    }
}

if ($GpuBackend -notin @("auto", "cuda", "rocm", "vulkan", "wgpu", "cpu")) {
    Write-Error "Invalid --gpu-backend: $GpuBackend (expected auto|cuda|rocm|vulkan|wgpu|cpu)"
    exit 2
}

$Profile = if ($ReleaseMode) { "release" } else { "debug" }
$CargoFlags = if ($ReleaseMode) { @("--release") } else { @() }
$KlawRemoteBin = Join-Path $Root "ops\remote\target\$Profile\klaw-remote.exe"

$CmdArgs = [System.Collections.Generic.List[string]]::new()
$CmdArgs.Add("worker")
$CmdArgs.Add("connect")

if (-not [string]::IsNullOrWhiteSpace($ConfigFile)) {
    $CmdArgs.Add("--config")
    $CmdArgs.Add($ConfigFile)
    if ($ServerSet) { $CmdArgs.Add("--server"); $CmdArgs.Add($ServerUrl) }
    if ($WorkerIdSet) { $CmdArgs.Add("--worker-id"); $CmdArgs.Add($WorkerId) }
    if ($GpuBackendSet) { $CmdArgs.Add("--gpu-backend"); $CmdArgs.Add($GpuBackend) }
} else {
    $CmdArgs.Add("--server"); $CmdArgs.Add($ServerUrl)
    $CmdArgs.Add("--worker-id"); $CmdArgs.Add($WorkerId)
    $CmdArgs.Add("--gpu-backend"); $CmdArgs.Add($GpuBackend)
}

if (-not [string]::IsNullOrWhiteSpace($MinIdleVramMb)) {
    $CmdArgs.Add("--min-idle-vram-mb")
    $CmdArgs.Add($MinIdleVramMb)
}
if (-not [string]::IsNullOrWhiteSpace($HeartbeatSec)) {
    $CmdArgs.Add("--heartbeat-sec")
    $CmdArgs.Add($HeartbeatSec)
}
if ($OnceMode) {
    $CmdArgs.Add("--once")
}

if ($DryRun) {
    Write-Output "[dry-run] profile=$Profile"
    Write-Output ("[dry-run] exec: $KlawRemoteBin " + ($CmdArgs -join " "))
    exit 0
}

if (-not (Test-Path $KlawRemoteBin)) {
    if (-not (Get-Command "cargo" -ErrorAction SilentlyContinue)) {
        throw "Required command not found: cargo"
    }
    Write-Host "== Building klaw-remote ($Profile)..."
    & cargo build --manifest-path (Join-Path $Root "ops\remote\Cargo.toml") @CargoFlags
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Write-Host "== Connecting klaw-remote worker (profile=$Profile)..."
& $KlawRemoteBin @CmdArgs
exit $LASTEXITCODE
