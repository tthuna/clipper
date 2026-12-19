fn main() {
    println!("cargo:rerun-if-changed=logo/clipper.ico");
    // GPUI loads icon 1 for the window; the tray uses it too.
    embed_resource::compile("clipper.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
