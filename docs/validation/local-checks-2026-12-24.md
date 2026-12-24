# DNA-Plus 本地验证记录（2026-12-24）

## 当前版本

- 分支：`review/dna-android-coui-2026-12-24`
- 提交：`fa13e3ee`

## 本地检查

| 检查 | 结果 |
|---|---|
| `cargo build --workspace --release --locked` | 通过 |
| `cargo test --workspace --release --locked` | 通过：`dna-core` 188 项、桌面端 14 项、`dna-jni` 10 项，均为 0 失败；1 项 doctest 被标记为 ignored。 |
| `cargo fmt --all -- --check` | 未通过：存在 rustfmt 差异，首个差异位于 `crates/dna-cli/src/cmds/erofs_check.rs:83`；本次未改写源文件。 |
| Android Gradle 单测 / APK | 本机未安装全局 Gradle，且未配置 Android SDK；未能本地执行。 |

## GitHub 状态

- [PR #1：CLI 交互模式与 mksuper 错误反馈](https://github.com/zhouzt0121/DNA-Plus/pull/1) 仍为 open；当前报告的 Linux、Windows、Android 检查均通过。
- [PR #2：Android COUI-Kit UI 迁移](https://github.com/zhouzt0121/DNA-Plus/pull/2) 仍为 open。当前两次 build 运行的 Linux 与 Android 检查通过，但 Windows Test 均失败：[run #50](https://github.com/zhouzt0121/DNA-Plus/actions/runs/51440508953)、[run #49](https://github.com/zhouzt0121/DNA-Plus/actions/runs/51440459107)。失败用例为 `tests::dispatch_via_json_string`（`crates/dna-jni/src/lib.rs:987`），Windows 输出 `bad escape \\U`，9 项通过、1 项失败；本机 Linux 同一 workspace 测试通过。Android APK 检查通过。
