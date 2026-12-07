# Configure the local Windows toolchain for Cargo, bindgen and the CMake-based dependencies.
# Dot-source it: `. scripts/env.ps1`.
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
if (Test-Path $vswhere) {
    # The developer shell calls vswhere by name.
    $env:Path = "$(Split-Path $vswhere);$env:Path"
    # -requires skips other products that share the installer, such as SQL Server Management Studio.
    $install = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($install) {
        & (Join-Path $install 'Common7/Tools/Launch-VsDevShell.ps1') -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
        $tools = Join-Path $install 'Common7/IDE/CommonExtensions/Microsoft/CMake'
        $env:Path = "$tools/CMake/bin;$tools/Ninja;$env:Path"
        $env:CMAKE_GENERATOR = 'Ninja'
    }
    # bindgen reads the GPU SDK headers through libclang.
    if (-not $env:LIBCLANG_PATH) {
        $bin = Join-Path $env:ProgramFiles 'LLVM/bin'
        if (-not (Test-Path (Join-Path $bin 'libclang.dll'))) {
            $dll = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC/Tools/Llvm/x64/bin/libclang.dll' | Select-Object -First 1
            $bin = if ($dll) { Split-Path $dll } else { $null }
        }
        if ($bin) { $env:LIBCLANG_PATH = $bin }
    }
}
$env:CMAKE_POLICY_VERSION_MINIMUM = '3.5'
