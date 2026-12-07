//! Platform shells around the shared core: each one owns the window or canvas, the input and
//! the choice of a game file source.

#[cfg(target_os = "android")]
pub mod android;
#[cfg(not(target_arch = "wasm32"))]
mod clock;
#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
pub mod desktop;
#[cfg(not(target_arch = "wasm32"))]
mod dir_store;
#[cfg(target_arch = "wasm32")]
mod idb_store;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
mod pack;
#[cfg(target_arch = "wasm32")]
pub mod web;
