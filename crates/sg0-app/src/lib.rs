//! STEINS;GATE 0 on PC, Android and the web.
//!
//! The core (script VM driving, scene, game font, 2D renderer, layout) is shared; [`assets`]
//! reads the game files through
//! interchangeable sources without blocking the render loop; [`platform`] holds what differs:
//! the window and input (winit on PC and Android, a Web Worker on the web).

mod app;
pub mod assets;
mod backlog;
mod chara;
mod controls;
mod dialogue;
mod extra_voices;
mod font;
mod hud;
mod layout;
mod menu;
mod message_layout;
mod movie;
pub mod platform;
mod render;
mod scene;
mod screens;
mod sound;
mod storage;
mod text;
mod thumbnails;
