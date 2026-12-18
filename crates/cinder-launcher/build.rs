//! Gives the launcher its icon (a Windows resource, see cinder-launcher.rc).

fn main() {
    println!("cargo:rerun-if-changed=cinder-launcher.rc");
    println!("cargo:rerun-if-changed=assets/cinder.ico");
    embed_resource::compile("cinder-launcher.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("compiling the launcher's resources");
}
