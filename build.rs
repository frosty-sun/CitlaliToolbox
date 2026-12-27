fn main() {
    // Windows 默认主线程栈只有 1MB；GPUI 调试构建的渲染调用链较深，容易栈溢出。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}
