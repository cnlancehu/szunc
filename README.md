# SZU Net Client

SZU Net Client，是使用 Rust 开发的深圳大学校园网客户端，免费且开源。教工区 / 宿舍区通用，自带适用于 Windows、macOS 的开机自启，以及电脑唤醒、网络变化时的自动重连功能。

## 使用指南

对于**使用指南及下载**，请查看 [文档](https://lance.hk/szunc/)。

## 下载方式

由于网络原因，程序使用 [git.lance.hk](https://git.lance.hk/Lance/szunc-releases/releases) 进行分发，你也可以从 [Github Releases](https://github.com/cnlancehu/szunc/releases) 下载。

## 开发历史

项目由 2026 年 9 月启动，对于代码的历史开发过程，可见 [开源前的项目仓库](https://git.lance.hk/Lance/szunc)。

## 一些实现细节

讲点我觉得有意思的。

### Slint 扎啤吧

通过 `cargo zigbuild` 构建 `glibc 2.17` 的 Linux 二进制文件时，`yeslogic-fontconfig-sys` 会依赖 Fontconfig 的开发库，交叉编译到 aarch64 时会变成一团糟。

禁用它的唯一办法是禁用 `system-font` feature，那么问题就来了 [#14890](https://github.com/slint-ui/slint/issues/14890)。

所以我们不得不手动 patch `fontique` `parley` 来默认禁用 `system-font`。

`skia-bindings` 也是这鬼样子所以我们把它也 patch 了一遍。

### Secrets

主要是照着 [Bun Secrets API](https://bun.com/docs/runtime/secrets) 写的，三平台实现都能照抄。

[Windows](https://github.com/oven-sh/bun/blob/main/src/jsc/bindings/SecretsWindows.cpp) [Darwin](https://github.com/oven-sh/bun/blob/main/src/jsc/bindings/SecretsDarwin.cpp) [Linux](https://github.com/oven-sh/bun/blob/main/src/jsc/bindings/SecretsLinux.cpp)

### IPC

抄的 `tauri-single-instance`，不满意然后大改了。

### Dr. Com 和 SRun 的抓包

Dr. Com 的客户端可以用 WireShark 直接抓 http，然后就能看见你的账号密码全是明文传的。

SRun 认证参考 [zu1k/srun](https://github.com/zu1k/srun)，手动分析 js 过于麻烦了。
