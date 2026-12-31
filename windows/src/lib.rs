//! haos-unattended-creator: Windows desktop tool that writes the unattended
//! Home Assistant OS installer image (`haos-installer-x86_64-usb.img`) to a
//! USB stick.
//!
//! The user interface follows the official Home Assistant Installer
//! (github.com/home-assistant/installer): the same light/dark palette, card
//! styling, step indicator and copy tone. What it creates is the unattended
//! installer: boot the stick on a PC and Home Assistant OS is installed with
//! no questions asked.

pub mod app;
pub mod drives;
pub mod icon;
pub mod image;
pub mod offline;
pub mod source;
pub mod theme;
pub mod util;
pub mod widgets;
pub mod writer;

#[cfg(windows)]
pub mod syswin;
