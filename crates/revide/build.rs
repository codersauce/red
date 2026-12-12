fn main() {
    #[cfg(windows)]
    {
        let path = "../../images/revide/revide.ico";
        println!("cargo:rerun-if-changed={path}");
        winresource::WindowsResource::new()
            .set_icon(path)
            .set("ProductName", "Revide")
            .set("FileDescription", "Revide editor")
            .compile()
            .expect("embed Revide icon");
    }
}
