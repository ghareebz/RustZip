#![forbid(unsafe_code)]

//! RustZip library crate exposing the core modules for both the GUI binary
//! and automated integration tests.

pub mod compression;
pub mod decompression;
pub mod file_manager;
pub mod gui;
pub mod statistics;
