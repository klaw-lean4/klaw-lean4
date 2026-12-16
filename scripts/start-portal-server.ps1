# Klaw Portal backend (klaw-serve) + frontend (Vite web/) one-click runner (Windows PowerShell)
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts\start-portal-server.ps1 [options]
#
# Options:
#   --store <DIR>        Plane 1 klaw-store directory (default: .\.klaw-portal-store)
#   --bind <HOST:PORT>   klaw-serve bind address (default: 127.0.0.1:18088)
#   --web-port <PORT>    Vite dev server port (default: 5173)
#   --sample             Build & ingest tests\samples\sample if --store does not exist
#   --backend-only       Run klaw-serve only
#   --web-only           Run web\ Vite dev server only
#   --release            Build & run Rust binaries with --release
#   --dry-run            Print planned actions without building or running
#   -h, --help           Show this help

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $Root

$StoreDir = ".\.klaw-portal-store"
$BindAddr = "127.0.0.1:18088"
$WebPort = "5173"
$UseSample = $false
$BackendOnly = $false
$WebOnly = $false
$ReleaseMode = $false
$DryRun = $false

function Show-Usage {
    @"
Usage:
  powershell -ExecutionPolicy Bypass -File scripts\start-portal-server.ps1 [options]

Options:
  --store <DIR>        Plane 1 klaw-store directory (default: .\.klaw-portal-store)
  --bind <HOST:PORT>   klaw-serve bind address (default: 127.0.0.1:18088)
  --web-port <PORT>    Vite dev server port (default: 5173)
  --sample             Build & ingest tests\samples\sample if --store does not exist
  --backend-only       Run klaw-serve only
  --web-only           Run web\ Vite dev server only
  --release            Build & run Rust binaries with --release
  --dry-run            Print planned actions without building or running
  -h, --help           Show this help
"@
}

$i = 0
while ($i -lt $args.Count) {
    $arg = [string]$args[$i]
    switch -Regex ($arg.ToLowerInvariant()) {
        "^(--store|-store)$" {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $StoreDir = [string]$args[$i + 1]
            $i += 2
        }
        "^(--bind|-bind)$" {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $BindAddr = [string]$args[$i + 1]
            $i += 2
        }
        "^(--web-port|-webport)$" {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $WebPort = [string]$args[$i + 1]
            $i += 2
        }
        "^(--sample|-sample)$" {
            $UseSample = $true
            $i += 1
        }
        "^(--backend-only|-backendonly)$" {
            $BackendOnly = $true
            $i += 1
        }
        "^(--web-only|-webonly)$" {
            $WebOnly = $true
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

if ($BackendOnly -and $WebOnly) {
    Write-Error "Cannot specify both --backend-only and --web-only."
    exit 2
}

$Profile = if ($ReleaseMode) { "release" } else { "debug" }
$CargoFlags = if ($ReleaseMode) { @("--release") } else { @() }

$KlawServeBin = Join-Path $Root "db\klaw-serve\target\$Profile\klaw-serve.exe"
$KlawBuildBin = Join-Path $Root "rust\target\$Profile\klaw-build.exe"
$KlawStoreBin = Join-Path $Root "rust\klaw-store\target\$Profile\klaw-store.exe"

$lastColon = $BindAddr.LastIndexOf(":")
if ($lastColon -gt 0) {
    $bindHost = $BindAddr.Substring(0, $lastColon)
    $bindPort = $BindAddr.Substring($lastColon + 1)
} else {
    $bindHost = $BindAddr
    $bindPort = "18088"
}
if ($bindHost -eq "0.0.0.0" -or $bindHost -eq "::" -or $bindHost -eq "[::]") {
    $ProxyUrl = "http://127.0.0.1:$bindPort"
} else {
    $ProxyUrl = "http://$BindAddr"
}

if ($DryRun) {
    Write-Output "[dry-run] mode: backend=$(-not $WebOnly), web=$(-not $BackendOnly), profile=$Profile"
    Write-Output "[dry-run] store=$StoreDir, bind=$BindAddr, web_port=$WebPort, sample=$UseSample"
    Write-Output "[dry-run] KLAW_SERVE_URL=$ProxyUrl"
    if (-not $WebOnly) {
        Write-Output "[dry-run] klaw-serve: $KlawServeBin --store $StoreDir --bind $BindAddr"
    }
    if (-not $BackendOnly) {
        Write-Output "[dry-run] web: npm --prefix web run dev -- --port $WebPort"
    }
    exit 0
}

function Ensure-Command($name) {
    if (-not (Get-Command $name -ErrorAction SilentlyContinue)) {
        throw "Required command not found: $name"
    }
}

if (-not $WebOnly) {
    if (-not (Test-Path $KlawServeBin)) {
        Ensure-Command "cargo"
        Write-Host "== Building klaw-serve ($Profile)..."
        & cargo build --manifest-path (Join-Path $Root "db\klaw-serve\Cargo.toml") @CargoFlags
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    $ManifestPath = Join-Path $StoreDir "manifest.json"
    if (-not (Test-Path $ManifestPath)) {
        if ($UseSample) {
            Ensure-Command "cargo"
            if (-not (Test-Path $KlawBuildBin)) {
                Write-Host "== Building klaw-build ($Profile)..."
                & cargo build --manifest-path (Join-Path $Root "rust\Cargo.toml") -p klaw-build @CargoFlags
                if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            }
            if (-not (Test-Path $KlawStoreBin)) {
                Write-Host "== Building klaw-store ($Profile)..."
                & cargo build --manifest-path (Join-Path $Root "rust\klaw-store\Cargo.toml") @CargoFlags
                if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            }

            $TmpBuild = Join-Path ([System.IO.Path]::GetTempPath()) ("klaw-sample-build-" + [System.Guid]::NewGuid().ToString("N"))
            New-Item -ItemType Directory -Force -Path $TmpBuild | Out-Null
            try {
                Write-Host "== Building sample data (tests\samples\sample)..."
                & $KlawBuildBin all --raw (Join-Path $Root "tests\samples\sample") --out $TmpBuild --no-lean --no-sem
                if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

                Write-Host "== Ingesting into klaw-store ($StoreDir)..."
                New-Item -ItemType Directory -Force -Path $StoreDir | Out-Null
                & $KlawStoreBin ingest --build-out $TmpBuild --store $StoreDir
                if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
            } finally {
                if (Test-Path $TmpBuild) {
                    Remove-Item -Recurse -Force $TmpBuild -ErrorAction SilentlyContinue
                }
            }
        } else {
            Write-Error "Store not found at $StoreDir. Pass --sample or an existing --store directory."
            exit 1
        }
    }
}

if (-not $BackendOnly) {
    Ensure-Command "npm"
    $NodeModules = Join-Path $Root "web\node_modules"
    if (-not (Test-Path $NodeModules)) {
        Write-Host "== Installing web\node_modules..."
        & npm --prefix (Join-Path $Root "web") install
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
}

if ($BackendOnly) {
    Write-Host "== Starting klaw-serve: http://$BindAddr (store=$StoreDir)"
    & $KlawServeBin --store $StoreDir --bind $BindAddr
    exit $LASTEXITCODE
}

$BackendProc = $null
$PrevServeUrl = $env:KLAW_SERVE_URL
try {
    if (-not $WebOnly) {
        Write-Host "== Starting klaw-serve in background: http://$BindAddr (store=$StoreDir)"
        $BackendProc = Start-Process -FilePath $KlawServeBin -ArgumentList @("--store", $StoreDir, "--bind", $BindAddr) -NoNewWindow -PassThru
        Start-Sleep -Seconds 1
        if ($BackendProc.HasExited) {
            throw "klaw-serve exited prematurely with code $($BackendProc.ExitCode)"
        }
    }

    Write-Host "== Starting Vite portal: http://127.0.0.1:$WebPort (KLAW_SERVE_URL=$ProxyUrl)"
    $env:KLAW_SERVE_URL = $ProxyUrl
    & npm --prefix (Join-Path $Root "web") run dev -- --port $WebPort
    exit $LASTEXITCODE
} finally {
    $env:KLAW_SERVE_URL = $PrevServeUrl
    if ($BackendProc -and (-not $BackendProc.HasExited)) {
        Write-Host "== Stopping klaw-serve (pid=$($BackendProc.Id))..."
        Stop-Process -Id $BackendProc.Id -Force -ErrorAction SilentlyContinue
    }
}
