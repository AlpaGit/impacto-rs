//! STEINS;GATE 0 on PC, Android and the web.
//!
//! The core (scene, 2D renderer, layout) is shared; [`assets`] reads the game files through
//! interchangeable sources without blocking the render loop; [`platform`] holds what differs:
//! the window and input (winit on PC and Android, a Web Worker on the web).

mod app;
pub mod assets;
mod layout;
pub mod platform;
mod render;
mod text;
