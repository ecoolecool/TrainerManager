//! 手动验证 pick_folder：直接弹出对话框。
//! 运行: cargo run -p tm-platform --example picktest
fn main() {
    println!("calling pick_folder...");
    let r = tm_platform::win::shell::pick_folder("选择修改器所在文件夹", Some(r"D:\Trainer"));
    println!("result: {:?}", r);
}