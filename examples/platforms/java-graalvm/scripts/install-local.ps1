param(
    [string]$Boltffi = "",
    [string]$GraalVmHome = $env:GRAALVM_HOME,
    [string]$JdkHome = $env:JAVA_HOME,
    [switch]$Release
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'common.ps1')

$example = Get-ExampleRoot
$repoRoot = Get-RepoRoot
Initialize-VsEnvironment
$boltffiPath = Resolve-Boltffi -Requested $Boltffi -RepoRoot $repoRoot
$graalHome = Resolve-GraalVmHome -Requested $GraalVmHome
$env:GRAALVM_HOME = $graalHome
$jdkTools = Resolve-JdkTools $JdkHome
$javac = $jdkTools[0]
$jar = $jdkTools[1]

$rustDir = Join-Path $example 'rust'
$packArgs = @('pack', 'java', '--experimental')
if ($Release) {
    $packArgs += '--release'
}
Push-Location $rustDir
try {
    & $boltffiPath @packArgs
    if ($LASTEXITCODE -ne 0) {
        throw "boltffi pack java failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

$jvmOutput = Join-Path $rustDir 'generated\jvm'
$graalvmOutput = Join-Path $rustDir 'generated\graalvm'
$manifestPath = Join-Path $graalvmOutput 'manifest.json'
if (-not (Test-Path $manifestPath)) {
    throw "packaging did not produce $manifestPath"
}

$classesDir = Join-Path $example 'target\jvm-classes'
if (Test-Path $classesDir) {
    Remove-Item -Recurse -Force $classesDir
}
New-Item -ItemType Directory -Force -Path $classesDir | Out-Null
$javaSources = @(Get-ChildItem $jvmOutput -Recurse -Filter *.java | ForEach-Object FullName)
if ($javaSources.Count -eq 0) {
    throw "no generated JVM Java sources found under $jvmOutput"
}
& $javac --release 17 -encoding UTF-8 -d $classesDir @javaSources
if ($LASTEXITCODE -ne 0) {
    throw "javac failed for the JVM variant with exit code $LASTEXITCODE"
}

$nativeOutput = Join-Path $jvmOutput 'native'
if (Test-Path $nativeOutput) {
    Copy-Item -Recurse -Force $nativeOutput (Join-Path $classesDir 'native')
}

$metadataDir = Join-Path $classesDir 'META-INF\maven\com.example\java-graalvm-example'
New-Item -ItemType Directory -Force -Path $metadataDir | Out-Null
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)
[System.IO.File]::WriteAllText(
    (Join-Path $metadataDir 'pom.properties'),
    "groupId=com.example`nartifactId=java-graalvm-example`nversion=0.1.0`n",
    $utf8NoBom
)

$localRepo = Join-Path $example 'local-repo'
if (Test-Path $localRepo) {
    Remove-Item -Recurse -Force $localRepo
}
$artifactDir = Join-Path $localRepo 'com\example\java-graalvm-example\0.1.0'
New-Item -ItemType Directory -Force -Path $artifactDir | Out-Null

$jarPath = Join-Path $artifactDir 'java-graalvm-example-0.1.0.jar'
& $jar cf $jarPath -C $classesDir .
if ($LASTEXITCODE -ne 0) {
    throw "jar creation failed for the JVM variant with exit code $LASTEXITCODE"
}

$pomPath = Join-Path $artifactDir 'java-graalvm-example-0.1.0.pom'
$pom = @'
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0"
         xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
         xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 https://maven.apache.org/xsd/maven-4.0.0.xsd">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>java-graalvm-example</artifactId>
  <version>0.1.0</version>
  <packaging>jar</packaging>
</project>
'@
[System.IO.File]::WriteAllText($pomPath, $pom, $utf8NoBom)

$bundlePath = Join-Path $artifactDir 'java-graalvm-example-native-0.1.0.zip'
& $jar cf $bundlePath -C $graalvmOutput .
if ($LASTEXITCODE -ne 0) {
    throw "jar creation failed for the GraalVM package bundle with exit code $LASTEXITCODE"
}

Write-Host "Installed JVM artifact: $jarPath"
Write-Host "Installed GraalVM native package bundle: $bundlePath"
Write-Host 'LOCAL_INSTALL_OK'
