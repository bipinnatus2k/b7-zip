# sync-ui-docs.ps1 — Re-sync the vendored gpui-kit spec corpus (docs/ui + skills) from upstream.
#
# The corpus is a verbatim mirror; local edits are forbidden (see docs/ui/README.md).
# This script clears the target sets and re-copies them from a GitHub archive of the
# pinned ref. Local files (docs/ui/README.md, docs/ui/mandate.md,
# docs/agents/ui-review-checklist.md, AGENTS.md) are never touched.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/sync-ui-docs.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/sync-ui-docs.ps1 -Ref <tag-or-sha> [-Repo owner/repo]
#
# Default Repo is the tracking fork (holds the pinned dev commit); switch to
# longbridge/gpui-kit once an official tag covers the desired ref.

param(
    [string]$Ref = "8d8cc6715e8f9f0765e8c1a0b005eb70f4c59b52",
    [string]$Repo = "bipinnatus2k/gpui-kit"
)

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Root = Split-Path -Parent $PSScriptRoot
$Tmp  = Join-Path ([IO.Path]::GetTempPath()) ("gpui-kit-sync-" + [guid]::NewGuid().ToString("N"))

# upstream path (inside the archive) -> local target relative to repo root
# Dir sets are cleared before copying; single files are overwritten.
$DirSets = @(
    @{ Up = "website/docs";                    Dst = "docs/ui/gpui-kit-docs" }
    @{ Up = "website/component";               Dst = "docs/ui/reference/component" }
    @{ Up = "website/base";                    Dst = "docs/ui/reference/base" }
    @{ Up = "website/shell";                   Dst = "docs/ui/reference/shell" }
    @{ Up = "skills/gpui-kit";                 Dst = ".agents/skills/gpui-kit" }
    @{ Up = "skills/gpui-kit-design-guides";   Dst = ".agents/skills/gpui-kit-design-guides" }
)
$FileSets = @(
    @{ Up = "docs/ARCHITECTURE.md";            Dst = "docs/ui/internals/ARCHITECTURE.md" }
    @{ Up = "docs/STYLING-AND-MOTION.md";      Dst = "docs/ui/internals/STYLING-AND-MOTION.md" }
    @{ Up = ".agents/COMPONENT_TEST_RULES.md"; Dst = ".agents/COMPONENT_TEST_RULES.md" }
)

function Copy-Set {
    param($SrcRoot, $UpPath, $DstPath)
    $src = Join-Path $SrcRoot $UpPath
    if (-not (Test-Path $src)) { throw "missing in archive: $UpPath" }
    $dst = Join-Path $Root $DstPath
    $dstParent = Split-Path -Parent $dst
    if (-not (Test-Path $dstParent)) { New-Item -ItemType Directory -Path $dstParent -Force | Out-Null }
    Copy-Item -Recurse -Force $src $dst
}

try {
    Write-Host "Downloading archive $Repo @ $Ref ..."
    New-Item -ItemType Directory -Path $Tmp | Out-Null
    $zip = Join-Path $Tmp "archive.zip"
    Invoke-WebRequest -UseBasicParsing "https://github.com/$Repo/archive/$Ref.zip" -OutFile $zip

    $unz = Join-Path $Tmp "unzipped"
    Expand-Archive $zip -DestinationPath $unz
    $SrcRoot = (Get-ChildItem $unz | Select-Object -First 1).FullName
    if (-not $SrcRoot) { throw "archive is empty" }

    foreach ($s in $DirSets) {
        $dst = Join-Path $Root $s.Dst
        if (Test-Path $dst) { Remove-Item -Recurse -Force $dst }
    }
    foreach ($s in $DirSets)  { Copy-Set $SrcRoot $s.Up $s.Dst }
    foreach ($s in $FileSets) { Copy-Set $SrcRoot $s.Up $s.Dst }

    $count = @{ }
    foreach ($s in $DirSets) {
        $n = (Get-ChildItem -Recurse -File (Join-Path $Root $s.Dst)).Count
        $count[$s.Dst] = $n
    }
    Write-Host "Synced $Repo @ $Ref"
    $count.GetEnumerator() | Sort-Object Name | ForEach-Object { Write-Host ("  {0,-45} {1,4} files" -f $_.Name, $_.Value) }
    Write-Host ("  {0,-45} {1,4} files" -f "docs/ui/internals + COMPONENT_TEST_RULES", ($FileSets | ForEach-Object { (Get-Item (Join-Path $Root $_.Dst)).Length } | Measure-Object -Sum).Count)
    Write-Host "Done. If upstream changed materially, re-check docs/ui/mandate.md section 4 for new conflicts."
}
finally {
    if (Test-Path $Tmp) { Remove-Item -Recurse -Force $Tmp }
}
