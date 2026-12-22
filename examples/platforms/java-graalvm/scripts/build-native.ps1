param(
    [string]$Boltffi = "",
    [string]$GraalVmHome = $env:GRAALVM_HOME,
    [string]$Maven = "",
    [string]$HotSpotJdk17 = $env:BOLTFFI_JDK17,
    [string]$HotSpotJdk25 = $env:BOLTFFI_JDK25,
    [string]$OutputName = "example-native",
    [switch]$SkipHotSpot,
    [switch]$SkipCleanRun
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'common.ps1')

function Invoke-NativeCapture {
    param([string]$Label, [string]$FilePath, [string[]]$Arguments)
    $output = & $FilePath @Arguments 2>&1
    $exitCode = $LASTEXITCODE
    $text = ($output | Out-String)
    if ($exitCode -ne 0) {
        Write-Host $text
        throw "$Label failed with exit code $exitCode"
    }
    return $text
}

function Get-ClassHashes {
    param([string]$Directory)
    $root = (Resolve-Path $Directory).Path
    return @(Get-ChildItem $root -Recurse -Filter *.class |
        Sort-Object FullName |
        ForEach-Object {
            $hash = (Get-FileHash -Algorithm SHA256 $_.FullName).Hash
            $relative = $_.FullName.Substring($root.Length).TrimStart([char[]]@('\', '/'))
            "$hash $relative"
        })
}

function Resolve-HotSpotJava {
    param([string]$JdkHome, [string]$Label)
    if (-not $JdkHome) { return $null }
    $candidates = if ($env:OS -eq 'Windows_NT') {
        @((Join-Path $JdkHome 'bin\java.exe'), (Join-Path $JdkHome 'bin\java'))
    } else {
        @((Join-Path $JdkHome 'bin/java'))
    }
    foreach ($candidate in $candidates) {
        if (Test-Path $candidate -PathType Leaf) {
            return (Resolve-Path $candidate).Path
        }
    }
    throw "$Label java executable not found under $JdkHome"
}

$example = Get-ExampleRoot
$repoRoot = Get-RepoRoot
$isWindowsPlatform = $env:OS -eq 'Windows_NT'
Initialize-VsEnvironment
$boltffiPath = Resolve-Boltffi -Requested $Boltffi -RepoRoot $repoRoot
$graalHome = Resolve-GraalVmHome -Requested $GraalVmHome
$mvn = Resolve-Maven -Requested $Maven
$localRepo = Join-Path $example 'local-repo'
$bundleZip = Join-Path $localRepo 'com\example\java-graalvm-example\0.1.0\java-graalvm-example-native-0.1.0.zip'
if (-not (Test-Path $bundleZip)) {
    throw "local repository bundle not found at $bundleZip; run scripts/install-local.ps1 first"
}
$repoUrl = ConvertTo-FileUrl $localRepo

Push-Location $example
try {
    & $mvn -q -U "-Dboltffi.repo.url=$repoUrl" package
    if ($LASTEXITCODE -ne 0) {
        throw "Maven package failed with exit code $LASTEXITCODE"
    }
    $mavenClasspathFile = Join-Path $example 'target\maven-classpath.txt'
    & $mvn -q -U "-Dboltffi.repo.url=$repoUrl" dependency:build-classpath "-Dmdep.outputFile=$mavenClasspathFile" "-DincludeScope=runtime"
    if ($LASTEXITCODE -ne 0) {
        throw "Maven dependency:build-classpath failed with exit code $LASTEXITCODE"
    }

    $consumerClasses = Join-Path $example 'target\classes'
    $mavenClasspath = (Get-Content $mavenClasspathFile -Raw).Trim()
    $separator = [System.IO.Path]::PathSeparator
    $hotspotClasspath = "$consumerClasses$separator$mavenClasspath"

    $classHashesBefore = @(Get-ClassHashes $consumerClasses)
    if ($classHashesBefore.Count -eq 0) {
        throw 'Maven did not produce any consumer class files'
    }

    if (-not $SkipHotSpot) {
        $java17 = Resolve-HotSpotJava -JdkHome $HotSpotJdk17 -Label 'HotSpot JDK 17'
        $java25 = Resolve-HotSpotJava -JdkHome $HotSpotJdk25 -Label 'HotSpot JDK 25'
        if (-not $java17 -and -not $java25) {
            Write-Warning 'Neither -HotSpotJdk17 nor -HotSpotJdk25 was provided; skipping HotSpot runs'
        }
        if ($java17) {
            $text = Invoke-NativeCapture -Label 'HotSpot JDK 17' -FilePath $java17 -Arguments @('-ea', '-cp', $hotspotClasspath, 'com.example.graalvm.ExampleConsumer')
            if ($text -notmatch 'GRAALVM_EXAMPLE_OK') { throw 'HotSpot JDK 17 run did not report GRAALVM_EXAMPLE_OK' }
            Write-Host 'HotSpot JDK 17: GRAALVM_EXAMPLE_OK'
        }
        if ($java25) {
            $text = Invoke-NativeCapture -Label 'HotSpot JDK 25' -FilePath $java25 -Arguments @('-ea', '-cp', $hotspotClasspath, 'com.example.graalvm.ExampleConsumer')
            if ($text -notmatch 'GRAALVM_EXAMPLE_OK') { throw 'HotSpot JDK 25 run did not report GRAALVM_EXAMPLE_OK' }
            Write-Host 'HotSpot JDK 25: GRAALVM_EXAMPLE_OK'
        }
    }
} finally {
    Pop-Location
}

$packageDir = Join-Path $example 'target\graalvm-package'
if (Test-Path $packageDir) {
    Remove-Item -Recurse -Force $packageDir
}
New-Item -ItemType Directory -Force -Path $packageDir | Out-Null
Expand-Archive -LiteralPath $bundleZip -DestinationPath $packageDir -Force

$inputClasspathFile = Join-Path $example 'target\image-classpath-input.txt'
[System.IO.File]::WriteAllText($inputClasspathFile, "$consumerClasses$separator$mavenClasspath", [System.Text.UTF8Encoding]::new($false))

$imageDirectory = Join-Path $example 'target\image-classpath'
& $boltffiPath java-image-classpath --manifest (Join-Path $packageDir 'manifest.json') --output $imageDirectory --classpath-file $inputClasspathFile
if ($LASTEXITCODE -ne 0) {
    throw "boltffi java-image-classpath failed with exit code $LASTEXITCODE"
}

$argsFile = Join-Path $imageDirectory 'native-image.args'
$nativeImage = if ($isWindowsPlatform) { Join-Path $graalHome 'bin\native-image.cmd' } else { Join-Path $graalHome 'bin/native-image' }
$outputBase = Join-Path $example "target\$OutputName"
$exePath = if ($isWindowsPlatform) { "$outputBase.exe" } else { $outputBase }
$mapPath = Join-Path $example "target\$OutputName.map"
foreach ($stale in @($exePath, $mapPath)) {
    if (Test-Path $stale) { Remove-Item -Force $stale }
}

$nativeArgs = @('--no-fallback', "@$argsFile")
if ($isWindowsPlatform) {
    $nativeArgs += "-H:NativeLinkerOption=/MAP:$mapPath"
} else {
    $nativeArgs += "-H:NativeLinkerOption=-Wl,-Map=$mapPath"
}
$nativeArgs += @('-o', $outputBase, 'com.example.graalvm.ExampleConsumer')

Write-Host "Building Native Image executable: $exePath"
$nativeOutput = & $nativeImage @nativeArgs 2>&1
$nativeExitCode = $LASTEXITCODE
$logPath = Join-Path $example "target\$OutputName.build.log"
$nativeOutput | Set-Content -Encoding utf8 $logPath
if ($nativeExitCode -ne 0) {
    $nativeOutput | Select-Object -Last 60 | Write-Host
    throw "native-image failed with exit code $nativeExitCode (full log: $logPath)"
}

$classHashesAfter = @(Get-ClassHashes $consumerClasses)
if (Compare-Object $classHashesBefore $classHashesAfter) {
    throw 'Consumer class files changed during the Native Image build'
}
Write-Host 'Consumer class hashes unchanged across HotSpot and Native Image builds'

if (-not (Test-Path $mapPath)) {
    throw "Native Image did not produce a link map at $mapPath"
}
$manifest = Get-Content (Join-Path $packageDir 'manifest.json') -Raw | ConvertFrom-Json
$requiredSymbols = @($manifest.targets[0].required_symbols)
$mapText = Get-Content $mapPath -Raw
$mappedSymbols = @($requiredSymbols | Where-Object { $mapText.Contains($_) })
if ($requiredSymbols.Count -gt 0 -and $mappedSymbols.Count -eq 0) {
    throw "link map $mapPath does not contain any generated static symbols"
}
Write-Host "Link map contains $($mappedSymbols.Count) required generated symbols"

if ($isWindowsPlatform -and (Get-Command dumpbin.exe -ErrorAction SilentlyContinue)) {
    $dependents = Invoke-NativeCapture -Label 'dumpbin /dependents' -FilePath 'dumpbin.exe' -Arguments @('/nologo', '/dependents', $exePath)
    if ($dependents -match 'java_graalvm_example(_jni)?\.dll') {
        throw 'Native executable imports a BoltFFI shared library'
    }
    $exports = Invoke-NativeCapture -Label 'dumpbin /exports' -FilePath 'dumpbin.exe' -Arguments @('/nologo', '/exports', $exePath)
    if ($exports -notmatch 'graal_attach_thread') {
        throw 'Native executable is missing expected GraalVM isolate exports'
    }
    Write-Host 'Windows imports/exports verified: no BoltFFI DLL import, isolate exports present'
} elseif (-not $isWindowsPlatform -and (Get-Command readelf -ErrorAction SilentlyContinue)) {
    $dynamic = Invoke-NativeCapture -Label 'readelf -d' -FilePath 'readelf' -Arguments @('-d', $exePath)
    if ($dynamic -match 'java_graalvm_example') {
        throw 'Native executable imports a BoltFFI shared library'
    }
    Write-Host 'ELF dynamic dependencies verified: no BoltFFI shared library'
}

$nativeText = Invoke-NativeCapture -Label 'Native Image executable' -FilePath $exePath -Arguments @()
if ($nativeText -notmatch 'GRAALVM_EXAMPLE_OK') {
    throw 'Native Image executable did not report GRAALVM_EXAMPLE_OK'
}
Write-Host 'Native Image: GRAALVM_EXAMPLE_OK'

if (-not $SkipCleanRun) {
    $cleanRoot = Join-Path ([System.IO.Path]::GetTempPath()) "boltffi-graalvm-example-clean-$PID"
    if (Test-Path $cleanRoot) { Remove-Item -Recurse -Force $cleanRoot }
    New-Item -ItemType Directory -Force -Path $cleanRoot | Out-Null
    $cleanExe = Join-Path $cleanRoot (Split-Path $exePath -Leaf)
    Copy-Item $exePath $cleanExe -Force
    $oldPath = $env:PATH
    try {
        if ($isWindowsPlatform) {
            $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
        } else {
            $env:PATH = '/usr/bin:/bin'
        }
        $cleanText = Invoke-NativeCapture -Label 'Clean Native Image executable' -FilePath $cleanExe -Arguments @()
        if ($cleanText -notmatch 'GRAALVM_EXAMPLE_OK') {
            throw 'Clean Native Image run did not report GRAALVM_EXAMPLE_OK'
        }
        Write-Host 'Clean-machine Native Image run: GRAALVM_EXAMPLE_OK'
    } finally {
        $env:PATH = $oldPath
        Remove-Item -Recurse -Force $cleanRoot -ErrorAction SilentlyContinue
    }
}

Write-Host 'NATIVE_BUILD_OK'
