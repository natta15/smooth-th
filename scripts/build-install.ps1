param(
    [ValidateSet("release", "fast")]
    [string]$Profile = "release",
    [string]$OutDir = "",
    [switch]$SkipChecks,
    [switch]$InstallLocal
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path (Split-Path -Parent $repoRoot) "smooth-th-install"
}

$cargoToml = Get-Content (Join-Path $repoRoot "Cargo.toml") -Raw
if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $version = $Matches[1]
} else {
    throw "Could not read workspace version from Cargo.toml"
}

$cargoHome = if ($env:CARGO_HOME -and (Test-Path $env:CARGO_HOME)) { $env:CARGO_HOME } elseif (Test-Path "D:\Rust\.cargo") { "D:\Rust\.cargo" } else { "$env:USERPROFILE\.cargo" }
$rustupHome = if ($env:RUSTUP_HOME -and (Test-Path $env:RUSTUP_HOME)) { $env:RUSTUP_HOME } elseif (Test-Path "D:\Rust\.rustup") { "D:\Rust\.rustup" } else { "$env:USERPROFILE\.rustup" }
$env:CARGO_HOME = $cargoHome
$env:RUSTUP_HOME = $rustupHome
$tc = "$rustupHome\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib"
$bin = "$tc\x86_64-pc-windows-gnu\bin"
$gnullvmSc = "$tc\x86_64-pc-windows-gnullvm\lib\self-contained"
$wrapper = "$cargoHome\bin\gnullvm-lld.cmd"
if (Test-Path $wrapper) {
    $env:PATH = "$cargoHome\bin;$bin;$env:PATH"
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = $wrapper
    $env:RUSTFLAGS = "-Dwarnings -C linker-flavor=ld.lld -C link-arg=-L$gnullvmSc"
    $target = "x86_64-pc-windows-gnullvm"
} else {
    $env:PATH = "$cargoHome\bin;$env:PATH"
    $env:RUSTFLAGS = "-Dwarnings"
    $target = ""
}

Push-Location $repoRoot
try {
    $targetArgs = @()
    if ($target) {
        $targetArgs = @("--target", $target)
    }

    if (-not $SkipChecks) {
        Write-Host "==> Checking formatting, clippy, and tests..." -ForegroundColor Cyan
        cargo fmt --all --check
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        cargo clippy --workspace --all-targets --locked @targetArgs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        cargo test --workspace --locked @targetArgs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    Write-Host "==> Building smooth-shell ($Profile) v$version..." -ForegroundColor Cyan
    cargo build -p smooth-shell --profile $Profile --locked @targetArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $profileDir = if ($Profile -eq "release") { "release" } else { $Profile }
    $builtExe = if ($target) {
        Join-Path $repoRoot "target\$target\$profileDir\smooth.exe"
    } else {
        Join-Path $repoRoot "target\$profileDir\smooth.exe"
    }
    if (-not (Test-Path $builtExe)) {
        throw "Built binary not found: $builtExe"
    }

    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

    $latestInstaller = Join-Path $OutDir "smooth-th-install.exe"
    $versionedInstaller = Join-Path $OutDir "smooth-th-install-v$version.exe"

    Copy-Item -Path $builtExe -Destination $versionedInstaller -Force
    Copy-Item -Path $builtExe -Destination $latestInstaller -Force

    $hash = (Get-FileHash -Path $latestInstaller -Algorithm SHA256).Hash.ToLowerInvariant()
    $sizeBytes = (Get-Item $latestInstaller).Length
    $sizeMB = [Math]::Round($sizeBytes / 1MB, 2)

    $sumsPath = Join-Path $OutDir "SHA256SUMS.txt"
    @(
        "$hash  smooth-th-install.exe"
        "$hash  smooth-th-install-v$version.exe"
    ) | Set-Content -Path $sumsPath -Encoding UTF8

    Write-Host "==> Exported installer files to $OutDir" -ForegroundColor Green
    Write-Host "    Version : $version ($Profile, $sizeMB MB)"
    Write-Host "    Latest  : $latestInstaller"
    Write-Host "    Tagged  : $versionedInstaller"
    Write-Host "    SHA-256 : $hash"

    if ($InstallLocal) {
        Write-Host "==> Installing locally on this PC..." -ForegroundColor Cyan
        $res = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
            CommandLine = "`"$latestInstaller`" --install"
        }
        if ($res.ReturnValue -ne 0) {
            throw "Failed to spawn local installer (WMI return $($res.ReturnValue))"
        }
        for ($i = 0; $i -lt 100; $i++) {
            if (-not (Get-Process -Id $res.ProcessId -ErrorAction SilentlyContinue)) { break }
            Start-Sleep -Milliseconds 100
        }
        Write-Host "==> Local installation complete." -ForegroundColor Green
    }
} finally {
    Pop-Location
}
