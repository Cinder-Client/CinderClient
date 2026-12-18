//! The interface Cinder plugins are built against: the WIT world
//! `cinder:plugin` in `wit/plugin.wit`.
//!
//! Plugins are WebAssembly components. They export `start`, `on-event`,
//! `on-timer` and `stop`, and import Cinder's `host` (logging, storage,
//! timers, time, permissions) and `discord` (the changes a plugin can switch
//! on) interfaces. Cinder's runtime (`cinder-core`) and the example plugins
//! generate their bindings from the same file.

/// The interface, as WIT text.
pub const WIT: &str = include_str!("../wit/plugin.wit");

#[cfg(test)]
mod tests {
    #[test]
    fn the_interface_is_the_cinder_plugin_world() {
        assert!(super::WIT.contains("package cinder:plugin"));
        assert!(super::WIT.contains("world plugin"));
    }
}
