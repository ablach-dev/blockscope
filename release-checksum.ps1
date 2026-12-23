param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$changes = git status --porcelain
if ($LASTEXITCODE -ne 0 -or $changes) { throw 'Build from a clean checkout before generating a checksum.' }
$commit = git rev-parse --verify HEAD
if ($LASTEXITCODE -ne 0) { throw 'Cannot identify source commit.' }
$package = cargo metadata --locked --offline --no-deps --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or $package.packages[0].name -ne 'blockscope') { throw 'Expected the Blockscope package.' }
$version = $package.packages[0].version
$file = Get-Item -LiteralPath $Exe
if ($file.Name -ne 'Blockscope.exe' -or $file.VersionInfo.ProductName -ne 'Blockscope' -or
    $file.VersionInfo.ProductVersion -notin @($version, "$version.0")) {
    throw "Expected Blockscope.exe version $version."
}
$hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
$manifest = Join-Path $file.DirectoryName 'SHA256SUMS.txt'
@("# Blockscope v$version", "# Source commit: $commit", "$hash  Blockscope.exe") |
    Set-Content -LiteralPath $manifest -Encoding Ascii
Get-Content -LiteralPath $manifest
