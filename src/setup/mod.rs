//! `hvents --setup`: edit the configuration in a browser while no events run

pub mod check;
pub mod files;
pub mod graph;
pub mod server;

pub use server::run;
