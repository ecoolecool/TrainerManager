//! 清单嵌入（契约 §2 坑 1 对策）：tm.manifest 是唯一出处，
//! 由 embed-resource 经 tm.rc 编进二进制，禁止手写第二份。
fn main() {
    #[cfg(windows)]
    {
        embed_resource::compile("tm.rc", embed_resource::NONE);
        println!("cargo:rerun-if-changed=tm.manifest");
        println!("cargo:rerun-if-changed=tm.rc");
    }
}