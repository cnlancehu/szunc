use std::{collections::HashMap, path::PathBuf};

fn main() {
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
