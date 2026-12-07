//! PC entry point: `cargo run -p sg0-app -- <USRDIR>`.

#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
fn main() -> anyhow::Result<()> {
    sg0_app::platform::desktop::main()
}

// Android and the web load the library instead; this binary only exists on PC.
#[cfg(any(target_os = "android", target_arch = "wasm32"))]
fn main() {}
