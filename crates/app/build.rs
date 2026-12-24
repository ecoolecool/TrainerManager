fn main() {
    // Embed the application icon (v0.9.30): resources\app.rc -> resources\app.ico
    embed_resource::compile("resources/app.rc", std::iter::empty::<&str>());
}