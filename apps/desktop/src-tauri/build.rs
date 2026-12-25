fn main() {
    #[cfg(all(target_os = "windows", target_env = "msvc"))]
    if std::env::var_os("CARGO_FEATURE_VULKAN").is_some() {
        // Delay-load vulkan-1.dll so SeaVoice.exe starts cleanly on Windows machines
        // without a GPU driver installed (engine-transcribe falls back to CPU before
        // touching any Vulkan entrypoint).
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:vulkan-1.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
    tauri_build::build()
}
