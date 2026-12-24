fn main() {
    println!("cargo:rerun-if-changed=assets/roundtrip.rc");
    println!("cargo:rerun-if-changed=assets/Roundtrip.ico");
    #[cfg(windows)]
    embed_resource::compile("assets/roundtrip.rc", embed_resource::ParamsIncludeDirs(["assets"]))
        .manifest_required()
        .unwrap();
}
