//! EasyScreenShotMaker: a lightweight screenshot capture and annotation tool.
//!
//! The crate is split into UI-independent modules (capture, document model,
//! image import) and the [`ui`] module, which glues them to the egui windows.

pub mod capture;
pub mod editor;
pub mod export;
pub mod geometry;
pub mod import;
pub mod keymap;
pub mod logging;
pub mod platform;
pub mod psd_file;
pub mod render;
pub mod settings;
pub mod ui;
