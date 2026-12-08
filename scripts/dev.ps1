$ErrorActionPreference = 'Stop'

$projectRoot = Split-Path -Parent $PSScriptRoot
$cargoCandidates = @(
  (Join-Path $env:USERPROFILE '.cargo\bin'),
  (Join-Path $env:USERPROFILE '.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin')
)

$cargoBin = $cargoCandidates | Where-Object { Test-Path (Join-Path $_ 'cargo.exe') } | Select-Object -First 1
if (-not $cargoBin) {
  throw 'Rust/Cargo nao foi encontrado. Instale rustup com: winget install Rustlang.Rustup'
}

$env:PATH = "$cargoBin;$env:PATH"
Set-Location -LiteralPath $projectRoot
& (Join-Path $projectRoot 'node_modules\.bin\tauri.cmd') dev
exit $LASTEXITCODE
