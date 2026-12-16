#[path = "build/locales.rs"]
mod locales;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/locales.rs");
    println!("cargo:rerun-if-changed=locales");
    locales::generate().expect("cannot compile translation resources");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var_os("CARGO_FEATURE_DESKTOP").is_none()
    {
        return;
    }
    use std::path::PathBuf;
    use std::process::Command;
    for resource in ["githalo.rc", "githalo.ico"] {
        println!("cargo:rerun-if-changed=windows/{resource}");
    }
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=GPUI_FXC_PATH");
    let compiler = std::env::var_os("RC")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("GPUI_FXC_PATH").map(|p| PathBuf::from(p).with_file_name("rc.exe"))
        })
        .unwrap_or_else(|| PathBuf::from("rc.exe"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let res = out.join("githalo.res");
    // Keep the PE version resource and the installer on the same Cargo version.
    let version = env!("CARGO_PKG_VERSION");
    let parts = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
    ]
    .map(|part| part.parse::<u16>().expect("Windows version component"));
    let [major, minor, patch] = parts;
    std::fs::write(
        out.join("githalo-version.h"),
        format!(
            "#define GITHALO_VERSION {major},{minor},{patch},0\n\
             #define GITHALO_VERSION_TEXT \"{version}\"\n"
        ),
    )
    .expect("cannot generate Windows version resource header");
    let status = Command::new(compiler)
        .current_dir("windows")
        .args(["/nologo", "/i"])
        .arg(&out)
        .arg("/fo")
        .arg(&res)
        .arg("githalo.rc")
        .status()
        .expect(
            "Run Cargo from a Visual Studio Developer PowerShell with Windows SDK rc.exe on PATH",
        );
    assert!(
        status.success(),
        "Windows resource compiler failed: {status}"
    );
    println!("cargo:rustc-link-arg-bin=githalo={}", res.display());
    // GPUI supplies the process manifest, including PerMonitorV2 and common controls.
    println!("cargo:rustc-link-arg-bin=githalo=/MANIFEST:NO");
    // The GPUI settings view can exhaust the default 1 MiB main stack in debug builds.
    // Reserve address space without increasing the initial stack commit.
    println!("cargo:rustc-link-arg-bin=githalo=/STACK:8388608");
}
