//! Kasi: a fast, light editor for C and C++ only.
#![forbid(unsafe_code)]
//! Everything except `app`, `editor` and `theme` is free of UI code, so it can be tested on its own.
pub mod app;
pub mod buffer;
pub mod checks;
pub mod clib;
pub mod complete;
pub mod fold;
pub mod hover;
pub mod lsp;
pub mod syntax;
pub mod term;
pub mod theme;
pub mod toolchain;
pub mod raster;
mod ui;
mod view;
pub mod window;
pub mod store;
pub mod update;
