#[path = "core/src/build.rs"]
mod core_build;
#[path = "core/src/icon_resource.rs"]
mod icon_resource;

fn main() {
    icon_resource::embed_app(Some(std::path::Path::new("assets/app.ico")), Some(std::path::Path::new("silentium.toml")));
    core_build::embed_font(std::path::Path::new("core"));
    let config = slint_build::CompilerConfiguration::new().with_edition((1, 19));
    slint_build::compile_with_config("ui/main.slint", config).expect("compile application UI");
}
