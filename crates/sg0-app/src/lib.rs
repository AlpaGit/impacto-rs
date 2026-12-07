//! STEINS;GATE 0 on PC, Android and the web.
//!
//! The core (scene, 2D renderer, layout) is shared; [`platform`] holds what differs: the
//! window and input (winit on PC and Android, a Web Worker on the web) and file access.

mod app;
mod image;
mod layout;
pub mod platform;
mod render;
mod text;
