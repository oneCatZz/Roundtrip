# Roundtrip

用 Rust 和 GPUI Kit 写的本地 API 客户端，支持 Mac 和 Windows。目前是早期版本，只有主界面和 HTTP 请求。

## 下载

在 Releases 页面下载：Windows 是单个 `.exe`，双击运行；Mac 是 `.dmg`，M 系列芯片选 `arm64`，Intel 选 `x64`。安装包没有代码签名，系统第一次打开时会提示来源未知。

## 从源码运行

先把 Rust 升到最新稳定版。1.97 不够，编译 gpui 会报 `unstable library feature`。

    rustup update stable
    cargo run

- macOS：需要 Xcode 命令行工具（`xcode-select --install`）。
- Windows：需要 Visual Studio 生成工具，勾选“使用 C++ 的桌面开发”。

第一次编译要下载并构建几百个依赖，会比较久。

## 能做什么

- 真实发送 HTTP / HTTPS 请求，并分段计时。`{{base}}` 指向程序自带的示例服务，只监听本机。
- 编辑方法、地址、参数、请求头和请求体；`⌘↩` / `Ctrl+Enter` 发送，发送中可以取消。
- 查看响应体（高亮、折叠）和响应头。
- 八套配色，深浅切换。

## 还没有

保存到文件、环境管理、鉴权、断言、导入、其他协议、设置页、英文界面。请求不支持代理、重定向、压缩和 HTTP/2。

## 代码

| 文件 | 内容 |
|---|---|
| `src/app.rs` | 主界面 |
| `src/http.rs` | 带分段计时的 HTTP 客户端和测试 |
| `src/demo.rs` | 本机示例服务 |
| `themes/roundtrip.json` | 主题文件，由 `tools/gen_theme.py` 生成 |

改配色时编辑 `tools/gen_theme.py` 里的 `S`，再运行 `python3 tools/gen_theme.py > themes/roundtrip.json`。

`driver` 功能只用于自动化检查，发布时不要打开。

## 发布新版本

改 `Cargo.toml` 里的 `version`，提交后推送同名标签（例如 `v0.1.1`），GitHub Actions 会打包并发布到 Releases。
