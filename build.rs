use std::{collections::HashMap, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/heads/main");

    let git_hash = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .expect("failed to execute git");

    let git_hash = String::from_utf8(git_hash.stdout).unwrap();
    println!("cargo::rustc-env=GIT_REV={}", git_hash.trim());

    let library = HashMap::from([(
        "lucide".to_string(),
        PathBuf::from(lucide_slint::lib()),
    )]);
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".to_string())
        .with_library_paths(library);

    slint_build::compile_with_config("ui/slint-project.json", config)
        .expect("Slint build failed");

    if cfg!(target_os = "windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("./assets/szunc-icon.ico");
        res.set("FileDescription", "SZU Net Client by Lance");
        res.compile().unwrap();
    }
}
