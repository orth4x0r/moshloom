# Build the release and put what another PC needs in one zip:
#   native\target\package\ilanaVisual-<version>.zip
# Run it from anywhere: powershell -ExecutionPolicy Bypass -File native\scripts\package.ps1
$ErrorActionPreference = 'Stop'
$native = Split-Path -Parent $PSScriptRoot

Push-Location $native
try {
    cargo build --release --locked -p mosh-app -p mosh-tap
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    $metadata = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}
$version = ($metadata.packages | Where-Object { $_.name -eq 'mosh-app' }).version
$release = Join-Path $metadata.target_directory 'release'

$name = "ilanaVisual-$version"
$package = Join-Path $metadata.target_directory 'package'
$folder = Join-Path $package $name
if (Test-Path -LiteralPath $folder) { Remove-Item -LiteralPath $folder -Recurse }
$licenses = Join-Path $folder 'licenses'
New-Item -ItemType Directory -Path $licenses -Force | Out-Null

# The Settings window installs the Ableton plugin from the mosh_tap.dll beside the app.
foreach ($file in 'ilanaVisual.exe', 'mosh_tap.dll') {
    Copy-Item -LiteralPath (Join-Path $release $file) -Destination $folder
}
Copy-Item -LiteralPath (Join-Path $native 'assets\package-readme.txt') -Destination (Join-Path $folder 'README.txt')
Copy-Item -LiteralPath (Join-Path $native 'CHANGELOG.md') -Destination $folder

# The fonts inside the exe ask for their licences to travel with it.
$fonts = Join-Path $native 'assets\fonts'
Copy-Item -LiteralPath (Join-Path $fonts 'Hack-Regular-LICENSE.txt') -Destination $licenses
Copy-Item -LiteralPath (Join-Path $fonts 'Ubuntu-Light-UFL.txt') -Destination $licenses
foreach ($font in 'grenzegotisch', 'spacegrotesk', 'unbounded') {
    Copy-Item -LiteralPath (Join-Path $fonts "$font\OFL.txt") -Destination (Join-Path $licenses "$font-OFL.txt")
}

$zip = Join-Path $package "$name.zip"
Compress-Archive -LiteralPath $folder -DestinationPath $zip -Force
Get-Item -LiteralPath $zip | Select-Object FullName, Length
