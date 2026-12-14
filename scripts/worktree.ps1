#!/usr/bin/env pwsh
# Git worktrees of this repository next to the clone, in ../worktrees/<repository>-<name>.
#
#   pwsh -File scripts/worktree.ps1 add <name> [-Branch <branch>] [-From <commit>]
#   pwsh -File scripts/worktree.ps1 remove <name> [-Force]
#   pwsh -File scripts/worktree.ps1 list
#
# A worktree gets its own node_modules (build.rs and check.ps1 install them on first use), never
# a junction to the clone's: `git worktree remove` on Windows walks into a junction and deletes
# what it points to, which twice emptied the clone's ui/ and website/node_modules. `remove`
# therefore unlinks every junction and symbolic link inside the worktree first, whoever made it.
#
# Builds of a worktree can share the clone's target directory:
#   $env:CARGO_TARGET_DIR = '<clone>/target'
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidateSet('add', 'remove', 'list')]
    [string]$Action,
    [Parameter(Position = 1)]
    [string]$Name,
    # The branch to create (add); an existing branch is checked out instead.
    [string]$Branch,
    # Where a new branch starts (add).
    [string]$From = 'HEAD',
    # Remove a worktree with uncommitted changes (remove).
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$common = (git -C $repo rev-parse --path-format=absolute --git-common-dir).Trim()
$clone = Split-Path -Parent $common
$root = Join-Path (Split-Path -Parent $clone) 'worktrees'
$prefix = (Split-Path -Leaf $clone) + '-'

function Get-WorktreePath([string]$Name) {
    if (-not $Name) { throw 'Name the worktree, for example: worktree.ps1 add fix-clipboard' }
    $leaf = if ($Name.StartsWith($prefix)) { $Name } else { $prefix + $Name }
    Join-Path $root $leaf
}

# Every junction and symbolic link under $Path, without walking into them. target/ and .git hold
# none of ours and are large, so only their own names are looked at.
function Get-Links([string]$Path) {
    $pending = [System.Collections.Generic.Stack[System.IO.DirectoryInfo]]::new()
    $pending.Push([System.IO.DirectoryInfo]::new($Path))
    while ($pending.Count) {
        $dir = $pending.Pop()
        foreach ($entry in $dir.EnumerateFileSystemInfos()) {
            if ($entry.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
                $entry
            } elseif ($entry -is [System.IO.DirectoryInfo] -and $entry.Name -notin 'target', '.git') {
                $pending.Push($entry)
            }
        }
    }
}

switch ($Action) {
    'list' {
        git -C $repo worktree list
    }
    'add' {
        $path = Get-WorktreePath $Name
        if (Test-Path -LiteralPath $path) { throw "$path already exists" }
        New-Item -ItemType Directory -Force -Path $root | Out-Null
        if (-not $Branch) {
            git -C $repo worktree add --detach $path $From
        } elseif (git -C $repo branch --list $Branch) {
            git -C $repo worktree add $path $Branch
        } else {
            git -C $repo worktree add -b $Branch $path $From
        }
        if ($LASTEXITCODE) { throw "git worktree add failed with exit code $LASTEXITCODE" }
        Write-Host "Worktree: $path"
        Write-Host "Shared build directory: `$env:CARGO_TARGET_DIR = '$(Join-Path $clone 'target')'"
    }
    'remove' {
        $path = Get-WorktreePath $Name
        if (-not (Test-Path -LiteralPath $path)) { throw "$path does not exist" }
        if ((Resolve-Path -LiteralPath $path).Path -eq $clone) { throw 'That is the clone itself' }
        foreach ($link in @(Get-Links $path)) {
            # Directory.Delete without recursion removes the link, not the folder it points to.
            if ($link -is [System.IO.DirectoryInfo]) {
                [System.IO.Directory]::Delete($link.FullName, $false)
            } else {
                [System.IO.File]::Delete($link.FullName)
            }
            Write-Host "Unlinked $($link.FullName)"
        }
        $arguments = @('-C', $repo, 'worktree', 'remove')
        if ($Force) { $arguments += '--force' }
        git @arguments $path
        if ($LASTEXITCODE) { throw "git worktree remove failed with exit code $LASTEXITCODE" }
        git -C $repo worktree prune
    }
}
