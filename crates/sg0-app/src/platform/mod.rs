//! Platform shells around the shared core: each one owns the window or canvas, the input and
//! the access to the game files.

#[cfg(target_os = "android")]
pub mod android;
#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
pub mod desktop;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
pub mod web;
