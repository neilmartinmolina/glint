// Glint, https://github.com/neilmartinmolina/glint
// Copyright (c) 2026 neilmartinmolina. MIT License, see LICENSE.

fn main() {
    // The icon (exe and tray) and the manifest (sharp text on high-DPI
    // screens, modern controls).
    println!("cargo:rerun-if-changed=assets/glint.rc");
    println!("cargo:rerun-if-changed=assets/glint.ico");
    println!("cargo:rerun-if-changed=assets/glint.manifest");
    embed_resource::compile("assets/glint.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
