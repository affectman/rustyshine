fn main() {
    #[cfg(feature = "driver")]
    build_driver();
}

#[cfg(feature = "driver")]
fn build_driver() {
    use std::{env, path::PathBuf};

    assert_eq!(env::var("TARGET").unwrap(), "x86_64-pc-windows-msvc");
    println!("cargo:rerun-if-env-changed=RUSTYSHINE_WDK_ROOT");
    println!("cargo:rerun-if-changed=wdk.cpp");
    let wdk = PathBuf::from(env::var_os("RUSTYSHINE_WDK_ROOT").expect("set RUSTYSHINE_WDK_ROOT"));
    let sdk = PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap()).join("Windows Kits/10");
    let version = "10.0.26100.0";
    let wdf = "2.31";
    let iddcx = "1.10";
    let wdk_include = wdk.join("Include").join(version);
    let sdk_include = sdk.join("Include").join(version);
    cc::Build::new()
        .cpp(true)
        .file("wdk.cpp")
        .define("UMDF_VERSION_MAJOR", "2")
        .define("UMDF_VERSION_MINOR", "31")
        .define("IDDCX_VERSION_MAJOR", "1")
        .define("IDDCX_VERSION_MINOR", "10")
        .define("IDDCX_MINIMUM_VERSION_REQUIRED", "4")
        .flag("/wd4324") // Alignment padding in WDF's headers.
        .include(wdk.join("Include/wdf/umdf").join(wdf))
        .include(wdk_include.join("um/iddcx").join(iddcx))
        .include(wdk_include.join("shared"))
        .include(wdk_include.join("um"))
        .include(sdk_include.join("shared"))
        .include(sdk_include.join("um"))
        .include(sdk_include.join("ucrt"))
        .compile("rustyshine_wdk");

    let wdf_lib = wdk.join("Lib/wdf/umdf/x64").join(wdf);
    let iddcx_lib = wdk
        .join("Lib")
        .join(version)
        .join("um/x64/iddcx")
        .join(iddcx);
    println!("cargo:rustc-link-search=native={}", wdf_lib.display());
    println!("cargo:rustc-link-search=native={}", iddcx_lib.display());
    println!("cargo:rustc-link-lib=static=IddCxStub");
    println!("cargo:rustc-link-lib=advapi32");
    println!("cargo:rustc-link-arg-cdylib=/EXPORT:FxDriverEntryUm");
    println!("cargo:rustc-link-arg=/WHOLEARCHIVE:WdfDriverStubUm.lib");
    version_resource(&sdk, version);
}

/// A VERSIONINFO resource with the crate version, so Setup and Explorer can read it.
#[cfg(feature = "driver")]
fn version_resource(sdk: &std::path::Path, sdk_version: &str) {
    use std::{env, fs, path::PathBuf, process::Command};

    let part = |name: &str| env::var(name).unwrap();
    let numbers = format!(
        "{},{},{},0",
        part("CARGO_PKG_VERSION_MAJOR"),
        part("CARGO_PKG_VERSION_MINOR"),
        part("CARGO_PKG_VERSION_PATCH")
    );
    let text = numbers.replace(',', ".");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let script = out.join("version.rc");
    let resource = out.join("version.res");
    fs::write(
        &script,
        format!(
            r#"#include <winver.h>
VS_VERSION_INFO VERSIONINFO
 FILEVERSION {numbers}
 PRODUCTVERSION {numbers}
 FILEFLAGSMASK VS_FFI_FILEFLAGSMASK
 FILEFLAGS 0
 FILEOS VOS_NT_WINDOWS32
 FILETYPE VFT_DLL
 FILESUBTYPE VFT2_UNKNOWN
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Rustyshine"
      VALUE "FileDescription", "Rustyshine Virtual Display driver"
      VALUE "FileVersion", "{text}"
      VALUE "InternalName", "rustyshine_vdisplay"
      VALUE "OriginalFilename", "rustyshine_vdisplay.dll"
      VALUE "ProductName", "Rustyshine"
      VALUE "ProductVersion", "{text}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
        ),
    )
    .unwrap();
    let include = sdk.join("Include").join(sdk_version);
    let status = Command::new(sdk.join("bin").join(sdk_version).join("x64/rc.exe"))
        .arg("/nologo")
        .arg("/I")
        .arg(include.join("um"))
        .arg("/I")
        .arg(include.join("shared"))
        .arg("/fo")
        .arg(&resource)
        .arg(&script)
        .status()
        .expect("run rc.exe from the Windows SDK");
    assert!(status.success(), "rc.exe failed");
    println!("cargo:rustc-link-arg-cdylib={}", resource.display());
}
