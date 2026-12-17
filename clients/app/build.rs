//! freeflow-app.exe shows FreeFlow's icon and name in Explorer and the Task
//! Manager.

fn main() {
    println!("cargo:rerun-if-changed=freeflow.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("freeflow.ico")
        .set("ProductName", "FreeFlow")
        .set("FileDescription", "FreeFlow");
    if let Err(why) = res.compile() {
        // Type checks from another system have no resource compiler.
        println!("cargo:warning=freeflow-app.exe has no icon: {why}");
    }
}
