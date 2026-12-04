mod config;
mod connection;
mod pages;
mod session;
mod window;

pub(crate) use session::run;

slint::include_modules!();
