Set-StrictMode -Version Latest

function Get-ExampleRoot {
    Split-Path $PSScriptRoot -Parent
}

function Get-RepoRoot {
    $example = Get-ExampleRoot
    Split-Path (Split-Path (Split-Path $example -Parent) -Parent) -Parent
}

function Resolve-Boltffi {
    param([string]$Requested, [string]$RepoRoot)
    $candidates = @()
    if ($Requested) {
        $candidates += $Requested
        if (Test-Path (Join-Path $RepoRoot $Requested)) {
            $candidates += (Join-Path $RepoRoot $Requested)
        }
    }
    if ($env:BOLTFFI) {
        $candidates += $env:BOLTFFI
    }
    $candidates += (Join-Path $RepoRoot 'target\debug\boltffi.exe')
    $candidates += (Join-Path $RepoRoot 'target\release\boltffi.exe')
    $candidates += (Join-Path $RepoRoot 'target\debug\boltffi')
    $candidates += (Join-Path $RepoRoot 'target\release\boltffi')
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path $candidate -PathType Leaf)) {
            return (Resolve-Path $candidate).Path
        }
    }
    foreach ($name in @('boltffi.exe', 'boltffi')) {
        $command = Get-Command $name -ErrorAction SilentlyContinue
        if ($command) {
            return $command.Source
        }
    }
    throw 'boltffi CLI not found; build it with `cargo build -p boltffi_cli --bin boltffi` or pass -Boltffi PATH'
}

function Resolve-GraalVmHome {
    param([string]$Requested)
    $candidates = @()
    if ($Requested) { $candidates += $Requested }
    if ($env:GRAALVM_HOME) { $candidates += $env:GRAALVM_HOME }
    foreach ($name in @('native-image.cmd', 'native-image.exe', 'native-image')) {
        $command = Get-Command $name -ErrorAction SilentlyContinue
        if ($command) {
            $bin = Split-Path $command.Source -Parent
            $candidates += (Split-Path $bin -Parent)
        }
    }
    foreach ($candidate in $candidates) {
        if (-not $candidate) { continue }
        if (-not (Test-Path $candidate)) { continue }
        $resolved = (Resolve-Path $candidate).Path
        $bin = Join-Path $resolved 'bin'
        foreach ($name in @('native-image.cmd', 'native-image.exe', 'native-image')) {
            if (Test-Path (Join-Path $bin $name)) {
                return $resolved
            }
        }
    }
    throw 'GraalVM JDK not found; set GRAALVM_HOME or pass -GraalVmHome pointing at a GraalVM JDK with native-image'
}

function Initialize-VsEnvironment {
    if ($env:OS -ne 'Windows_NT') { return }
    if (Get-Command cl.exe -ErrorAction SilentlyContinue) { return }
    $vcvarsCandidates = @()
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path $vswhere) {
        $installations = & $vswhere -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
        foreach ($installation in $installations) {
            $vcvarsCandidates += (Join-Path $installation 'VC\Auxiliary\Build\vcvars64.bat')
        }
    }
    $vcvarsCandidates += (Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat')
    $vcvarsCandidates += (Join-Path $env:ProgramFiles 'Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat')
    $vcvarsCandidates += (Join-Path $env:ProgramFiles 'Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat')
    $vcvarsCandidates += (Join-Path $env:ProgramFiles 'Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat')
    $vcvars = $vcvarsCandidates | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    if (-not $vcvars) {
        throw 'MSVC compiler not found on PATH and vcvars64.bat was not found; run from an x64 Native Tools command prompt or install Visual Studio Build Tools'
    }
    $lines = & cmd.exe /c "call `"$vcvars`" >nul 2>&1 && set"
    if ($LASTEXITCODE -ne 0) {
        throw "failed to initialize MSVC environment from $vcvars"
    }
    foreach ($line in $lines) {
        $index = $line.IndexOf('=')
        if ($index -le 0) { continue }
        $name = $line.Substring(0, $index)
        $value = $line.Substring($index + 1)
        [Environment]::SetEnvironmentVariable($name, $value, 'Process')
    }
    if (-not (Get-Command cl.exe -ErrorAction SilentlyContinue)) {
        throw "MSVC cl.exe is still unavailable after loading $vcvars"
    }
}

function Resolve-JdkTools {
    param([string]$RequestedHome)
    $homes = @()
    if ($RequestedHome) { $homes += $RequestedHome }
    if ($env:JAVA_HOME) { $homes += $env:JAVA_HOME }
    foreach ($jdkHome in $homes) {
        if (-not $jdkHome) { continue }
        $bin = Join-Path $jdkHome 'bin'
        $javacNames = if ($env:OS -eq 'Windows_NT') { @('javac.exe', 'javac') } else { @('javac') }
        $jarNames = if ($env:OS -eq 'Windows_NT') { @('jar.exe', 'jar') } else { @('jar') }
        $javac = $null
        foreach ($name in $javacNames) {
            $candidate = Join-Path $bin $name
            if (Test-Path $candidate) { $javac = $candidate; break }
        }
        $jar = $null
        foreach ($name in $jarNames) {
            $candidate = Join-Path $bin $name
            if (Test-Path $candidate) { $jar = $candidate; break }
        }
        if ($javac -and $jar) {
            return @($javac, $jar)
        }
    }
    $javacCommand = Get-Command javac -ErrorAction SilentlyContinue
    $jarCommand = Get-Command jar -ErrorAction SilentlyContinue
    if ($javacCommand -and $jarCommand) {
        return @($javacCommand.Source, $jarCommand.Source)
    }
    throw 'JDK tools javac/jar not found; set JAVA_HOME or pass -JdkHome'
}

function Resolve-Maven {
    param([string]$Requested)
    $candidates = @()
    if ($Requested) { $candidates += $Requested }
    foreach ($name in @('mvn.cmd', 'mvn')) {
        $command = Get-Command $name -ErrorAction SilentlyContinue
        if ($command) { $candidates += $command.Source }
    }
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path $candidate -PathType Leaf)) {
            return (Resolve-Path $candidate).Path
        }
    }
    throw 'Maven not found; install Maven or pass -Maven PATH'
}

function ConvertTo-FileUrl {
    param([string]$Path)
    $full = [System.IO.Path]::GetFullPath($Path)
    $uri = ([System.Uri]$full).AbsoluteUri.TrimEnd('/')
    return $uri
}
