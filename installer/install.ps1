param(
    [string]$Version = "",
    [string]$LocalDist = "",
    [switch]$Minimal,
    [switch]$Full,
    [switch]$WithNative,
    [switch]$WithEditor,
    [switch]$WithBook,
    [switch]$Yes
)

$ErrorActionPreference = "Stop"

# Legacy bundled installer compatibility (install.bat / IExpress next to blaze.exe)
if ($PSScriptRoot -and (Test-Path "$PSScriptRoot\blaze.exe") -and -not $LocalDist) {
    $legacyDir = "$env:LOCALAPPDATA\Blaze"
    Write-Host "Installing bundled Blaze into $legacyDir ..."
    New-Item -ItemType Directory -Force -Path $legacyDir | Out-Null
    Copy-Item -Path "$PSScriptRoot\blaze.exe" -Destination "$legacyDir\blaze.exe" -Force
    if (Test-Path "$PSScriptRoot\blazew.exe") {
        Copy-Item -Path "$PSScriptRoot\blazew.exe" -Destination "$legacyDir\blazew.exe" -Force
    }
    if (Test-Path "$PSScriptRoot\blaze.ico") {
        Copy-Item -Path "$PSScriptRoot\blaze.ico" -Destination "$legacyDir\blaze.ico" -Force
    }
    $userPath = [Environment]::GetEnvironmentVariable("PATH", "User")
    if ($userPath -notmatch [regex]::Escape($legacyDir)) {
        [Environment]::SetEnvironmentVariable("PATH", ($userPath.TrimEnd(";") + ";" + $legacyDir).TrimStart(";"), "User")
    }
    Write-Host " [OK] Bundled installation complete."
    return
}

$repo = if ($env:BLAZE_REPO) { $env:BLAZE_REPO } else { "MysticMoods/Blaze" }
$blazeHome = if ($env:BLAZE_HOME) { $env:BLAZE_HOME } else { Join-Path $env:USERPROFILE ".blaze" }

if ($Full) {
    $WithNative = $true
    $WithEditor = $true
    $WithBook = $true
}

if (-not $Minimal -and -not $Full -and -not $WithNative -and -not $WithEditor -and -not $WithBook -and -not $Yes) {
    if ([Environment]::UserInteractive -and -not [Console]::IsInputRedirected) {
        Write-Host "Select optional components (core binary + stdlib is always installed):"
        if ((Read-Host "  Check/install Native AOT toolchain? [y/N]") -match '^[Yy]') { $WithNative = $true }
        if ((Read-Host "  Install VS Code / Antigravity extension (.vsix)? [y/N]") -match '^[Yy]') { $WithEditor = $true }
        if ((Read-Host "  Download Blaze Textbook PDF? [y/N]") -match '^[Yy]') { $WithBook = $true }
    }
}

$arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "aarch64" } else { "x86_64" }
$triple = "$arch-pc-windows-msvc"

if (-not $Version) {
    if ($LocalDist) {
        $match = Get-ChildItem -Path $LocalDist -Filter "blaze-v*-*.zip" -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($match -and $match.Name -match '^blaze-v([0-9]+\.[0-9]+\.[0-9]+)-') {
            $Version = $Matches[1]
        } else {
            $Version = "1.5.0"
        }
    } else {
        try {
            $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/latest" -Headers @{ "User-Agent" = "blaze-installer" }
            $Version = ($rel.tag_name -replace '^v', '')
        } catch {
            $tags = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/tags" -Headers @{ "User-Agent" = "blaze-installer" }
            if ($tags -and $tags.Count -gt 0) {
                $Version = ($tags[0].name -replace '^v', '')
            } else {
                $Version = "1.5.0"
            }
        }
    }
}

function Verify-Sha256($filePath, $sumsPath) {
    $base = Split-Path $filePath -Leaf
    $expected = $null
    foreach ($line in Get-Content $sumsPath) {
        $parts = ($line.Trim() -split '\s+')
        if ($parts.Count -ge 2) {
            $name = ($parts[1].TrimStart('*') -split '[\\/]')[-1]
            if ($name -eq $base) {
                $expected = $parts[0].ToLowerInvariant()
                break
            }
        }
    }
    if (-not $expected) {
        throw "SHA256SUMS.txt does not list $base"
    }
    $actual = (Get-FileHash -Path $filePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "SHA-256 verification failed for ${base}: expected $expected, got $actual"
    }
    Write-Host "  [ok] SHA-256 verified: $base"
}

function Obtain-Asset($name, $dest) {
    if ($LocalDist) {
        $src = Join-Path $LocalDist $name
        if (-not (Test-Path $src)) {
            throw "Missing local dist asset: $src"
        }
        Copy-Item -Path $src -Destination $dest -Force
    } else {
        $url = "https://github.com/$repo/releases/download/v$Version/$name"
        Invoke-WebRequest -Uri $url -OutFile $dest -UseBasicParsing
    }
}

$staging = Join-Path ([IO.Path]::GetTempPath()) ("blaze-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $staging | Out-Null

try {
    $archiveName = "blaze-v$Version-$triple.zip"
    $sumsPath = Join-Path $staging "SHA256SUMS.txt"
    $archivePath = Join-Path $staging $archiveName

    Obtain-Asset "SHA256SUMS.txt" $sumsPath
    Obtain-Asset $archiveName $archivePath
    Verify-Sha256 $archivePath $sumsPath

    $extractDir = Join-Path $staging "extracted"
    Expand-Archive -LiteralPath $archivePath -DestinationPath $extractDir -Force

    $srcRoot = $extractDir
    if (-not (Test-Path "$srcRoot\blaze.exe") -and -not (Test-Path "$srcRoot\bin\blaze.exe")) {
        $sub = Get-ChildItem -Path $extractDir -Directory | Select-Object -First 1
        if ($sub) { $srcRoot = $sub.FullName }
    }
    $srcBlaze = if (Test-Path "$srcRoot\bin\blaze.exe") { "$srcRoot\bin\blaze.exe" } else { "$srcRoot\blaze.exe" }
    $srcBlazew = if (Test-Path "$srcRoot\bin\blazew.exe") { "$srcRoot\bin\blazew.exe" } else { "$srcRoot\blazew.exe" }
    if (-not (Test-Path $srcBlaze)) {
        throw "Extracted archive does not contain blaze.exe"
    }

    $binDir = Join-Path $blazeHome "bin"
    $stdlibDir = Join-Path $blazeHome "stdlib"
    $pkgDir = Join-Path $blazeHome "packages"
    $docsDir = Join-Path $blazeHome "docs"
    New-Item -ItemType Directory -Force -Path $binDir, $pkgDir, $docsDir | Out-Null

    Copy-Item -Path $srcBlaze -Destination (Join-Path $binDir "blaze.exe") -Force
    if (Test-Path $srcBlazew) {
        Copy-Item -Path $srcBlazew -Destination (Join-Path $binDir "blazew.exe") -Force
    }
    if (Test-Path "$srcRoot\stdlib") {
        if (Test-Path $stdlibDir) { Remove-Item -Recurse -Force $stdlibDir }
        Copy-Item -Path "$srcRoot\stdlib" -Destination $stdlibDir -Recurse -Force
    }

    $userPath = [Environment]::GetEnvironmentVariable("PATH", "User")
    if (-not $userPath) { $userPath = "" }
    if ($userPath -notmatch [regex]::Escape($binDir)) {
        $updated = ($userPath.TrimEnd(";") + ";" + $binDir).TrimStart(";")
        [Environment]::SetEnvironmentVariable("PATH", $updated, "User")
    }
    $env:PATH = "$binDir;$env:PATH"

    $components = @("core")

    if ($WithNative) {
        $hasCompiler = (Get-Command gcc -ErrorAction SilentlyContinue) -or (Get-Command clang -ErrorAction SilentlyContinue) -or (Get-Command cl -ErrorAction SilentlyContinue)
        if ($hasCompiler) {
            Write-Host "  [ok] Native C compiler detected."
            $components += "native-toolchain"
        } else {
            Write-Host "  [!] No C compiler (gcc/clang/cl) detected."
            if ((Get-Command winget -ErrorAction SilentlyContinue) -and ($Yes -or ((Read-Host "      Install LLVM/Clang via winget? [y/N]") -match '^[Yy]'))) {
                winget install -e --id LLVM.LLVM
                $components += "native-toolchain"
            }
        }
    }

    if ($WithBook) {
        $pdfName = "Blaze-v$Version-Textbook.pdf"
        $pdfTmp = Join-Path $staging $pdfName
        Obtain-Asset $pdfName $pdfTmp
        Verify-Sha256 $pdfTmp $sumsPath
        Copy-Item -Path $pdfTmp -Destination (Join-Path $docsDir $pdfName) -Force
        $components += "textbook"
        Write-Host "  [ok] Installed $pdfName -> $docsDir"
    }

    if ($WithEditor) {
        $vsixName = "blaze-lang-$Version.vsix"
        $vsixTmp = Join-Path $staging $vsixName
        Obtain-Asset $vsixName $vsixTmp
        Verify-Sha256 $vsixTmp $sumsPath
        $edDir = Join-Path $blazeHome "editor"
        New-Item -ItemType Directory -Force -Path $edDir | Out-Null
        $vsixDest = Join-Path $edDir $vsixName
        Copy-Item -Path $vsixTmp -Destination $vsixDest -Force
        foreach ($ed in @("code", "antigravity")) {
            if (Get-Command $ed -ErrorAction SilentlyContinue) {
                & $ed --install-extension $vsixDest --force | Out-Null
                Write-Host "  [ok] Installed $vsixName into $ed"
            }
        }
        $components += "editor-extension"
    }

    $manifest = @{
        version = $Version
        installed_at = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
        source = if ($LocalDist) { "local:$LocalDist" } else { "github:$repo" }
        components = $components
        packages = @{}
    }
    $manifest | ConvertTo-Json -Depth 4 | Set-Content -Path (Join-Path $blazeHome "manifest.json") -Encoding UTF8

    Write-Host ""
    Write-Host "Blaze v$Version installed to $blazeHome"
    & (Join-Path $binDir "blaze.exe") --version
} finally {
    Remove-Item -Recurse -Force $staging -ErrorAction SilentlyContinue
}
