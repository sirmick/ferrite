//! Compile the C++ SoapySDR shim and link it whole-archive (its only
//! entry point is a static `Registry` constructor, which a normal static
//! link would discard).
//!
//! SoapySDR is found via `SOAPYSDR_PREFIX` / `SOAPY_SDR_ROOT`, else ferrite's local
//! `soapysdr/` prefix (`scripts/build-soapysdr.sh`), else /usr/local, /usr.

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let mut candidates: Vec<PathBuf> = std::env::var_os("SOAPYSDR_PREFIX")
        .or_else(|| std::env::var_os("SOAPY_SDR_ROOT"))
        .map(PathBuf::from)
        .into_iter()
        .collect();
    for up in ["../../soapysdr", "../../../../soapysdr"] {
        candidates.push(manifest.join(up));
    }
    candidates.push("/usr/local".into());
    candidates.push("/usr".into());
    let prefix = candidates
        .into_iter()
        .find(|p| p.join("include/SoapySDR/Device.hpp").exists())
        .expect("SoapySDR headers not found; set SOAPYSDR_PREFIX");

    println!("cargo:rerun-if-changed=soapy/RspdxDevice.cpp");
    println!("cargo:rerun-if-env-changed=SOAPYSDR_PREFIX");
    println!("cargo:rerun-if-env-changed=SOAPY_SDR_ROOT");
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .file("soapy/RspdxDevice.cpp")
        .include(prefix.join("include"))
        .flag_if_supported("-fvisibility=default")
        .warnings(true)
        .cargo_metadata(false)
        .compile("rspdx_soapy_shim");

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static:+whole-archive=rspdx_soapy_shim");
    for lib in ["lib", "lib64", "lib/x86_64-linux-gnu"] {
        let d = prefix.join(lib);
        if d.join("libSoapySDR.dll.a").exists() {
            println!("cargo:rustc-link-search=native={}", d.display());
        } else if d.join("libSoapySDR.so").exists() {
            println!("cargo:rustc-link-search=native={}", d.display());
            println!("cargo:rustc-link-arg=-Wl,-rpath,{}", d.display());
        }
    }
    println!("cargo:rustc-link-lib=dylib=SoapySDR");
    println!("cargo:rustc-link-lib=dylib=stdc++");
}
