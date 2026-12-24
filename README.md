# Roundtrip

用 Rust 和 GPUI Kit 写的本地 API 客户端，支持 Mac 和 Windows。不用登录，数据都在自己电脑上。

## 下载

在 Releases 页面下载：Windows 是 `setup.exe` 安装程序，会建好开始菜单和桌面快捷方式，不需要管理员权限；Mac 是 `.dmg`，M 系列芯片选 `arm64`，Intel 选 `x64`。安装包没有购买代码签名证书，系统第一次打开时会提示来源未知。

Mac 版用固定的自签名证书签名，升级到新版本后，钥匙串里存的密钥仍然可以直接读取，不会再弹窗询问。

维护者：证书以 `.p12` 的 base64 存放在仓库 Secrets `MACOS_CERTIFICATE_P12`、`MACOS_CERTIFICATE_PASSWORD` 中，打包时由 `scripts/import-signing-certificate.sh` 导入临时钥匙串；没有这两个 Secret 时回退为 ad-hoc 签名，推送标签发布时则直接报错。

## 能做什么

- HTTP、GraphQL、WebSocket，分段显示一次往返的耗时；HTTP 响应是事件流（SSE）时逐条显示
- 环境变量、鉴权（Bearer、Basic、API Key）、断言和批量测试
- 导入 cURL、Postman 集合、OpenAPI（JSON / YAML）；导出 cURL。焦点不在输入框里时，直接按 `Ctrl+V`（Mac 是 `⌘V`）就能导入剪贴板里的 cURL
- 请求体可选 JSON、XML、urlencoded 表单、multipart 表单（可传文件）或单个文件，Content-Type 自动带上；JSON 会标出语法错误，可以格式化，也可以写 `//` 和 `/* */` 注释，发送时会去掉
- 响应按格式化、表格、原文、十六进制或图片查看，可以存到本地
- 内置 GPUI Kit 官方仓库的全部主题（Apache-2.0），也可以自定义颜色；界面字体和代码字体分开设置，中英文界面
- Windows 上关闭窗口会收进托盘，右键托盘图标可以退出

## 文件放在哪里

集合默认在用户目录的 `Roundtrip` 文件夹，可以在设置里换：

    Roundtrip/
      environments.toml        环境变量
      collections/订单/订单列表.toml   每个请求一个文件

整个文件夹可以直接放进 Git。密钥存在系统钥匙串，文件里只有名字；换电脑后需要重新填一次。

## 还没有

gRPC、OAuth 2.0 授权流程、Mock、接口文档。请求不支持代理、重定向、压缩和 HTTP/2。

## 从源码运行

先把 Rust 升到最新稳定版（1.97 不够），再运行：

    rustup update stable
    cargo run

macOS 需要 Xcode 命令行工具，Windows 需要 Visual Studio 生成工具里的“使用 C++ 的桌面开发”。如果编译器崩溃，先设置环境变量 `RUST_MIN_STACK=67108864`。

## 代码

| 文件 | 内容 |
|---|---|
| `app.rs` | 状态和操作 |
| `shell.rs` `request.rs` `response.rs` `pages.rs` `settings.rs` | 界面 |
| `http.rs` | HTTP、WebSocket、SSE 客户端 |
| `model.rs` `store.rs` `secrets.rs` | 接口模型、文件读写、钥匙串 |
| `import.rs` | 导入和导出 |
| `theme.rs` `i18n.rs` `en.txt` | 配色字体、界面语言 |
| `demo.rs` | 测试用的本机服务，不进正式程序 |

`driver` 功能只用于自动化检查，发布时不要打开。

## 发布新版本

改 `Cargo.toml` 里的 `version`，提交后推送同名标签（例如 `v0.2.0`），GitHub Actions 会打包并发布到 Releases。
