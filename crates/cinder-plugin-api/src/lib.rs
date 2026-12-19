//! the interface plugins build against: the cinder:plugin world in wit/plugin.wit
//! plugins are wasm components exporting start, on-event, on-timer, stop and importing
//! host (logging, storage, timers, time, permissions) and discord (what they can switch on).
//! the runtime and the plugins generate bindings from the same file

pub const WIT: &str = include_str!("../wit/plugin.wit");

#[cfg(test)]
mod tests {
    #[test]
    fn the_interface_is_the_cinder_plugin_world() {
        assert!(super::WIT.contains("package cinder:plugin"));
        assert!(super::WIT.contains("world plugin"));
    }
}
