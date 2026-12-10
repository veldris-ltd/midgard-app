//! Emits `cfg(midgard_release)` for release builds of this crate, so the guard in
//! `src/lib.rs` refuses a release build that carries the test-only hooks. Reads
//! nothing but `PROFILE`, like `crypto/pqc-agility/build.rs`. (AMN-CRY-044) [AC-M-6]

fn main() {
    println!("cargo::rustc-check-cfg=cfg(midgard_release)");
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        println!("cargo::rustc-cfg=midgard_release");
    }
    println!("cargo::rerun-if-changed=build.rs");
}
