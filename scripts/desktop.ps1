$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$tauri = Join-Path $root 'node_modules/@tauri-apps/cli/tauri.js'
$target = Join-Path $root 'src-tauri/target'
$manifest = Join-Path $root 'src-tauri/Cargo.toml'
$command = $args | Select-Object -First 1

function Assert-BuildPath([string] $path) {
    $absolute = [IO.Path]::GetFullPath($path)
    $comparison = [StringComparison]::OrdinalIgnoreCase
    if (!$absolute.StartsWith($target + [IO.Path]::DirectorySeparatorChar, $comparison)) {
        throw "La ruta de compilacion queda fuera de target: $absolute"
    }
    for ($parent = $absolute; !$parent.Equals($root, $comparison); $parent = Split-Path -Parent $parent) {
        if ((Test-Path -LiteralPath $parent) -and
            ((Get-Item -LiteralPath $parent -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "La ruta de compilacion tiene un enlace: $parent"
        }
    }
}

function Clear-Intermediates([string] $path) {
    Assert-BuildPath $path
    if (!(Test-Path -LiteralPath $path)) { return }
    if (Get-ChildItem -LiteralPath $path -Force -Recurse -Attributes ReparsePoint | Select-Object -First 1) {
        throw "Hay un enlace dentro de los archivos de compilacion: $path"
    }
    Remove-Item -LiteralPath $path -Recurse -Force
}

function Remove-OldInstallers([datetime] $started) {
    $config = Get-Content -LiteralPath (Join-Path $root 'src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json
    $bundle = Join-Path $target 'release/bundle'
    $packaged = $false
    foreach ($format in @('nsis', 'msi')) {
        $folder = Join-Path $bundle $format
        Assert-BuildPath $folder
        if (!(Test-Path -LiteralPath $folder -PathType Container)) { continue }
        $files = @(Get-ChildItem -LiteralPath $folder -File | Where-Object {
            $_.Name -match '^Sonidos_\d+\.\d+\.\d+_x64(?:-setup\.exe|_[\w-]+\.msi)$'
        })
        $current = "Sonidos_$($config.version)_"
        $generated = @($files | Where-Object { $_.Name.StartsWith($current) -and $_.LastWriteTimeUtc -ge $started })
        if ($generated.Count -eq 0) { continue }
        foreach ($file in $generated) {
            $checksum = "$($file.FullName).sha256"
            Assert-BuildPath $checksum
            $stream = [IO.File]::OpenRead($file.FullName)
            try {
                $sha256 = [Security.Cryptography.SHA256]::Create()
                try {
                    $hash = [BitConverter]::ToString($sha256.ComputeHash($stream)).Replace('-', '').ToLowerInvariant()
                } finally {
                    $sha256.Dispose()
                }
            } finally {
                $stream.Dispose()
            }
            [IO.File]::WriteAllText($checksum, "$hash  $($file.Name)`n", [Text.Encoding]::ASCII)
        }
        $packaged = $true
        foreach ($file in $files | Where-Object { [version]($_.Name.Split('_')[1]) -lt [version]$config.version }) {
            foreach ($path in @($file.FullName, "$($file.FullName).sha256")) {
                Assert-BuildPath $path
                if (Test-Path -LiteralPath $path -PathType Leaf) {
                    Remove-Item -LiteralPath $path -Force
                }
            }
        }
    }
    return $packaged
}

function Remove-OldWebViewInstallers {
    $folder = Join-Path $target '.tauri/x64'
    Assert-BuildPath $folder
    if (!(Test-Path -LiteralPath $folder -PathType Container)) { return }
    $files = @(Get-ChildItem -LiteralPath $folder -Directory | Where-Object {
        $_.Name -match '^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$'
    } | ForEach-Object {
        $path = Join-Path $_.FullName 'MicrosoftEdgeWebView2RuntimeInstallerX64.exe'
        Assert-BuildPath $path
        if (Test-Path -LiteralPath $path -PathType Leaf) { Get-Item -LiteralPath $path }
    })
    $files | Sort-Object LastWriteTimeUtc -Descending | Select-Object -Skip 1 | ForEach-Object {
        Remove-Item -LiteralPath $_.FullName -Force
        if (!(Get-ChildItem -LiteralPath $_.DirectoryName -Force | Select-Object -First 1)) {
            Remove-Item -LiteralPath $_.DirectoryName
        }
    }
}

if ($command -notin @('dev', 'build', 'bundle', 'rust-test', 'rust-clippy')) {
    & node $tauri @args
    exit $LASTEXITCODE
}

Set-Location -LiteralPath $root
$intermediates = Join-Path $target '.sonidos-intermediate'
$lockPath = Join-Path $target '.sonidos-build.lock'
Assert-BuildPath $intermediates
Assert-BuildPath $lockPath
[IO.Directory]::CreateDirectory($target) | Out-Null
try {
    $lock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')
} catch [IO.IOException] {
    throw 'Hay otra compilacion o prueba de escritorio en curso.'
}

try {
    Clear-Intermediates $intermediates
    $env:CARGO_TARGET_DIR = $target
    $env:CARGO_BUILD_BUILD_DIR = $intermediates
    $started = [datetime]::UtcNow
    if ($command -in @('rust-test', 'rust-clippy')) {
        $cargoCommand = $command.Substring('rust-'.Length)
        $cargoArguments = @($args | Select-Object -Skip 1)
        & cargo $cargoCommand --manifest-path $manifest --locked @cargoArguments
    } else {
        & node $tauri @args
    }
    $result = $LASTEXITCODE
    if ($result -eq 0 -and $command -in @('build', 'bundle') -and (Remove-OldInstallers $started)) {
        Remove-OldWebViewInstallers
    }
} finally {
    try {
        Clear-Intermediates $intermediates
    } finally {
        $lock.Dispose()
    }
}
exit $result
