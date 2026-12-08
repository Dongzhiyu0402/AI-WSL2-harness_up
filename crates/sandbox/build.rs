//! 构建期锁 L2：`_danger_unsafe_no_sandbox` 不许进 release 产物（04 §4.7）。
//!
//! 为什么不靠"记得别开"：这个 feature 一旦进了发布二进制，等于 D08（fail-closed）
//! 不存在，而它在源码里只有一个短名字、在 Cargo.toml 里只有一行。
//! **靠人记得的事一律做成编译期硬拦**——这是本项目反复使用的同一条手法。
//!
//! 注意 WB12 要求"非测试代码里不许 panic!"：这一条是**故意的**，它只在 `build.rs`
//! 里、只在 release 构建期触发，不会出现在运行期路径上。

fn main() {
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| String::from("unknown"));
    // feature 名 `_danger_...` 的首字母下划线会被保留，所以这里有两个下划线。
    let danger = std::env::var("CARGO_FEATURE__DANGER_UNSAFE_NO_SANDBOX").is_ok();

    if profile == "release" && danger {
        // WB12-OK: 构建期阻断，非运行期路径；这正是 L2 锁本身。
        panic!(
            "_danger_unsafe_no_sandbox must not be used in release builds \
             (04 §4.7 L2). Drop the feature, or build with --profile dev."
        );
    }

    // 只有 build.rs 自己变了才重跑，不因为源码改动而重新执行这段判断。
    println!("cargo:rerun-if-changed=build.rs");
}
