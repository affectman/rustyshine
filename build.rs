use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

/// A digest of the files under `paths`, directories walked in order, and of `extra`.
/// A missing file counts as empty. The hasher may differ between toolchains, which
/// only costs one more run.
fn digest(paths: &[&Path], extra: &[String]) -> String {
    fn walk(path: &Path, hasher: &mut DefaultHasher) {
        path.hash(hasher);
        if path.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(path)
                .unwrap()
                .flatten()
                .map(|entry| entry.path())
                .collect();
            entries.sort();
            for entry in entries {
                walk(&entry, hasher);
            }
        } else {
            fs::read(path).unwrap_or_default().hash(hasher);
        }
    }
    let mut hasher = DefaultHasher::new();
    for path in paths {
        walk(path, &mut hasher);
    }
    extra.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Run `generate` unless the inputs summed up in `digest` are the ones that made
/// `outputs` last time. The script reruns on every commit for the version label, and
/// bindgen and fxc alone take seconds.
fn unless_unchanged(name: &str, digest: String, outputs: &[PathBuf], generate: impl FnOnce()) {
    let stamp = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(format!("{name}.stamp"));
    if fs::read_to_string(&stamp).is_ok_and(|saved| saved == digest)
        && outputs.iter().all(|output| output.is_file())
    {
        return;
    }
    let _ = fs::remove_file(&stamp);
    generate();
    fs::write(stamp, digest).unwrap();
}

const BINDINGS: [(&str, &str, &str, &str); 3] = [
    (
        "nvenc",
        "nv_bindings.h",
        "NV_.*",
        "RS_NV_.*|NVENCAPI_VERSION|NVENC_INFINITE_GOPLENGTH",
    ),
    (
        "amf",
        "amf_bindings.h",
        "AMF(Factory|Context|Component|Caps|Buffer|Surface|Data|VariantStruct|Init_Fn|QueryVersion_Fn)|AMF_VIDEO_ENCODER_.*",
        "RS_AMF_VERSION",
    ),
    (
        "qsv",
        "qsv_bindings.h",
        "RsMFX.*|mfxExtVideoSignalInfo|mfxImplType|mfxAccelerationMode|mfxMemoryFlags|mfxLoader|mfxSession|mfxSyncPoint",
        "MFX_.*|RS_MFX_.*",
    ),
];

fn sdk_bindings() {
    let native = Path::new("src/platform/windows/native");
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let target = std::env::var("TARGET").unwrap();
    let mut include_dirs = Vec::new();
    if target.contains("msvc") {
        for (key, value) in cc::Build::new().get_compiler().get_envs() {
            if key.eq_ignore_ascii_case("INCLUDE") {
                include_dirs.extend(std::env::split_paths(value).filter(|path| path.is_dir()));
            }
        }
    }
    let headers: Vec<_> = BINDINGS
        .iter()
        .map(|(_, header, _, _)| native.join(header))
        .collect();
    for header in &headers {
        println!("cargo:rerun-if-changed={}", header.display());
    }
    // The SDK headers the pinned headers include, the system headers by their
    // directories, and this script for the bindgen options.
    let mut inputs: Vec<&Path> = headers.iter().map(PathBuf::as_path).collect();
    let (sdk, nvenc) = (native.join("sdk"), native.join("nvEncodeAPI.h"));
    inputs.extend([sdk.as_path(), nvenc.as_path(), Path::new("build.rs")]);
    let mut extra = vec![target.clone()];
    extra.extend(include_dirs.iter().map(|dir| dir.display().to_string()));
    let outputs: Vec<_> = BINDINGS
        .iter()
        .map(|(name, _, _, _)| output.join(format!("{name}.rs")))
        .collect();
    unless_unchanged("bindings", digest(&inputs, &extra), &outputs, || {
        generate_bindings(native, &output, &target, &include_dirs)
    });
}

fn generate_bindings(native: &Path, output: &Path, target: &str, include_dirs: &[PathBuf]) {
    for (name, header, types, vars) in BINDINGS {
        let header = native.join(header);
        let mut builder = bindgen::Builder::default()
            .header(header.to_str().unwrap())
            .clang_args(["-x", "c", "-target", target, "-DUNICODE", "-D_UNICODE"])
            .allowlist_type(types)
            .allowlist_var(vars)
            .prepend_enum_name(false)
            .derive_default(true)
            .generate_comments(false)
            .layout_tests(true);
        for path in include_dirs {
            builder = builder
                .clang_arg("-isystem")
                .clang_arg(path.to_string_lossy());
        }
        builder
            .generate()
            .expect("Generate bindings to the pinned GPU SDK")
            .write_to_file(output.join(format!("{name}.rs")))
            .unwrap();
    }
}

/// An HLSL source and the shaders it holds: entry point, profile, output name.
type Shaders = (
    &'static str,
    &'static [(&'static str, &'static str, &'static str)],
);

const SHADERS: [Shaders; 3] = [
    (
        "capture/ports/cursor.hlsl",
        &[
            ("vertex", "vs_4_0", "cursor_vertex"),
            ("pixel", "ps_4_0", "cursor_pixel"),
        ],
    ),
    (
        "capture/ports/shader_nv12.hlsl",
        &[
            ("vertex", "vs_5_0", "nv12_vertex"),
            ("luma", "ps_5_0", "nv12_luma"),
            ("chroma", "ps_5_0", "nv12_chroma"),
            ("luma_cursor", "ps_5_0", "nv12_luma_cursor"),
            ("chroma_cursor", "ps_5_0", "nv12_chroma_cursor"),
            ("hdr_luma", "ps_5_0", "nv12_hdr_luma"),
            ("hdr_chroma", "ps_5_0", "nv12_hdr_chroma"),
        ],
    ),
    (
        "capture/video/compare.hlsl",
        &[("main", "cs_5_0", "frame_compare")],
    ),
];

fn build_windows_shaders() {
    // The compiler found on PATH is watched as a file: following PATH itself would
    // rerun the script whenever a shell or an IDE changes PATH.
    println!("cargo:rerun-if-env-changed=RUSTYSHINE_FXC");
    let compiler = env::var_os("RUSTYSHINE_FXC")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("PATH").and_then(|path| {
                env::split_paths(&path)
                    .map(|dir| dir.join("fxc.exe"))
                    .find(|path| path.is_file())
            })
        })
        .or_else(|| embed_resource::find_windows_sdk_tool("fxc.exe"))
        .expect("Install Windows SDK with fxc.exe or set RUSTYSHINE_FXC to the compiler path");
    println!("cargo:rerun-if-changed={}", compiler.display());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let windows = Path::new("src/platform/windows");
    let sources: Vec<_> = SHADERS
        .iter()
        .map(|(source, _)| windows.join(source))
        .collect();
    for source in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
    }
    let mut inputs: Vec<&Path> = sources.iter().map(PathBuf::as_path).collect();
    inputs.extend([compiler.as_path(), Path::new("build.rs")]);
    let outputs: Vec<_> = SHADERS
        .iter()
        .flat_map(|(_, shaders)| shaders.iter())
        .map(|(_, _, name)| out.join(format!("{name}.dxbc")))
        .collect();
    unless_unchanged("shaders", digest(&inputs, &[]), &outputs, || {
        compile_shaders(&compiler, &out, &sources)
    });
}

fn compile_shaders(compiler: &Path, out: &Path, sources: &[PathBuf]) {
    for ((_, shaders), source) in SHADERS.iter().zip(sources) {
        for &(entry, profile, name) in *shaders {
            let object = out.join(format!("{name}.dxbc"));
            // D3DCompile used flags 0, which selects optimization level 1.
            let result = Command::new(compiler)
                .args(["/nologo", "/O1", "/E", entry, "/T", profile, "/Fo"])
                .arg(&object)
                .arg(source)
                .output()
                .unwrap_or_else(|err| panic!("Run {}: {err}", compiler.display()));
            assert!(
                result.status.success(),
                "fxc failed for {} ({entry}, {profile}): {}\n{}\n{}",
                source.display(),
                result.status,
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr),
            );
            assert!(
                fs::read(&object).is_ok_and(|bytes| bytes.starts_with(b"DXBC")),
                "fxc did not produce DXBC for {} ({entry}, {profile})",
                source.display(),
            );
        }
    }
}

fn newest(path: &Path) -> SystemTime {
    let metadata = fs::metadata(path).expect("panel source");
    let mut time = metadata.modified().unwrap();
    if metadata.is_dir() {
        for file in fs::read_dir(path).unwrap().flatten() {
            time = time.max(newest(&file.path()));
        }
    }
    time
}
fn build_panel() {
    let ui = Path::new("ui");
    let sources = [
        "src",
        "public",
        "index.html",
        "package.json",
        "package-lock.json",
        "tsconfig.json",
        "vite.config.ts",
    ];
    let mut latest = SystemTime::UNIX_EPOCH;
    for name in sources {
        println!("cargo:rerun-if-changed=ui/{name}");
        latest = latest.max(newest(&ui.join(name)));
    }
    if [
        "index.html",
        "panel.css",
        "panel.js",
        "favicon.svg",
        "fonts/fira-sans-400.woff2",
        "fonts/fira-sans-500.woff2",
        "fonts/fira-sans-600.woff2",
        "fonts/fira-sans-xc-600.woff2",
        "fonts/fira-sans-xc-700.woff2",
    ]
    .iter()
    .all(|file| {
        fs::metadata(ui.join("dist").join(file))
            .and_then(|m| m.modified())
            .is_ok_and(|built| built >= latest)
    }) {
        return;
    }
    let npm = |args: &[&str]| {
        let exe = if cfg!(windows) { "npm.cmd" } else { "npm" };
        assert!(
            std::process::Command::new(exe)
                .current_dir(ui)
                .args(args)
                .status()
                .expect("Install Node.js 22.12+ and npm to build the React panel")
                .success(),
            "Panel build failed: npm {args:?}"
        );
    };
    let lock = fs::read(ui.join("package-lock.json")).unwrap();
    let stamp = ui.join("node_modules/.rustyshine-lock");
    if fs::read(&stamp).ok().as_ref() != Some(&lock) {
        npm(&["ci", "--no-audit", "--no-fund"]);
        fs::write(stamp, &lock).unwrap();
    }
    npm(&["run", "build"]);
}

/// The commit the binary is built from, for the installer and its receipts.
/// Returns that label for the version resource.
fn embed_commit() -> String {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    // A local build of an uncommitted tree can name and order itself explicitly, so
    // it does not pose as the release built from the same commit and the broker
    // accepts it over that release. Unset, the commit decides both.
    println!("cargo:rerun-if-env-changed=RUSTYSHINE_BUILD_LABEL");
    println!("cargo:rerun-if-env-changed=RUSTYSHINE_BUILD_SERIAL");
    let explicit = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
    let commit = explicit("RUSTYSHINE_BUILD_LABEL")
        .or_else(|| git(&["rev-parse", "--short=7", "HEAD"]))
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=RUSTYSHINE_COMMIT={commit}");
    // The commit time orders builds. The broker refuses an update older than itself.
    let serial = explicit("RUSTYSHINE_BUILD_SERIAL")
        .filter(|v| v.parse::<u64>().is_ok())
        .or_else(|| git(&["log", "-1", "--format=%ct"]))
        .unwrap_or_else(|| "0".into());
    println!("cargo:rustc-env=RUSTYSHINE_SERIAL={serial}");
    if let Some(dir) = git(&["rev-parse", "--git-dir"]) {
        let dir = std::path::PathBuf::from(dir);
        println!("cargo:rerun-if-changed={}", dir.join("HEAD").display());
        if let Some(head) = git(&["rev-parse", "--symbolic-full-name", "HEAD"]) {
            println!("cargo:rerun-if-changed={}", dir.join(head).display());
        }
    }
    commit
}

/// The VERSIONINFO of rustyshine.exe. Without it Explorer, Task Manager and the list
/// of startup apps show a bare file name. rustyshine.rc includes this file, which
/// embed-resource finds in OUT_DIR. The numeric constants stand in for <winver.h>,
/// which rc.exe sees only with the SDK headers in INCLUDE.
fn version_resource(commit: &str) {
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = ["MAJOR", "MINOR", "PATCH"]
        .map(|part| env::var(format!("CARGO_PKG_VERSION_{part}")).unwrap())
        .join(",");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(
        out.join("version.rc"),
        format!(
            r#"1 VERSIONINFO
 FILEVERSION {numbers},0
 PRODUCTVERSION {numbers},0
 FILEFLAGSMASK 0x3fL
 FILEFLAGS 0x0L
 FILEOS 0x40004L
 FILETYPE 0x1L
 FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Rustyshine"
      VALUE "FileDescription", "Rustyshine"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "rustyshine"
      VALUE "OriginalFilename", "rustyshine.exe"
      VALUE "ProductName", "Rustyshine"
      VALUE "ProductVersion", "{version}+{commit}"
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
}

fn main() {
    let commit = embed_commit();
    build_panel();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        build_windows_shaders();
        version_resource(&commit);
        println!("cargo:rerun-if-changed=src/platform/windows/native/rustyshine.rc");
        println!("cargo:rerun-if-changed=src/platform/windows/native/rustyshine.ico");
        println!("cargo:rerun-if-changed=src/platform/windows/native/rustyshine-tray.ico");
        println!("cargo:rerun-if-changed=src/platform/windows/native/rustyshine.manifest");
        embed_resource::compile(
            "src/platform/windows/native/rustyshine.rc",
            embed_resource::NONE,
        )
        .manifest_required()
        .expect("Failed to embed the Windows icons and version");
        println!("cargo:rerun-if-changed=src/platform/windows/native/sdk");
        println!("cargo:rerun-if-changed=src/platform/windows/native/nvEncodeAPI.h");
        sdk_bindings();
    } else if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/platform/macos/native.m");
        println!("cargo:rerun-if-changed=src/platform/macos/input.inc");
        cc::Build::new()
            .file("src/platform/macos/native.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .flag("-mmacosx-version-min=13.0")
            .compile("rustyshine_mac");
        for framework in [
            "AppKit",
            "Foundation",
            "CoreFoundation",
            "CoreGraphics",
            "CoreMedia",
            "CoreVideo",
            "VideoToolbox",
            "ScreenCaptureKit",
            "ApplicationServices",
            "AudioToolbox",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        println!("cargo:rustc-link-lib=objc");
    }
}
