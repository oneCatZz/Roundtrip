# Roundtrip

适用于 Windows 和 macOS 的本地 API 客户端。无需登录，项目和请求历史保存在本机。支持 HTTP、GraphQL、WebSocket 和 SSE。

## 下载安装

前往 [GitHub Releases](https://github.com/oneCatZz/Roundtrip/releases) 下载对应的安装包。

| 系统 | 安装包文件名结尾 |
| --- | --- |
| Windows x64 | `windows-x64-setup.exe` |
| macOS（Apple 芯片） | `macos-arm64.dmg` |
| macOS（Intel 芯片） | `macos-x64.dmg` |

首次打开时，系统可能提示来源未知。安装后可在「设置 → 版本」中检查更新。

## 快速上手

1. 复制一条 cURL 命令，点击输入框外的区域，按 `Ctrl+V`（macOS 用 `⌘V`）导入。
2. 在「环境变量」中添加 `baseUrl`，把请求地址改成 `{{baseUrl}}/orders`。切换环境即可复用同一请求。
3. 发送请求后按 `Ctrl+F`（macOS 用 `⌘F`）搜索，或输入 `$.data[*].id` 筛选 JSON 字段。右键字段可创建断言或提取变量。

## 常用功能

| 功能 | 用法 |
| --- | --- |
| 分组配置 | 悬停在左侧分组名称上，点击设置按钮，统一配置基础地址、公共请求头和鉴权。单个请求可覆盖或禁用继承。 |
| 鉴权与环境保护 | 支持 Bearer Token、Basic、API Key 和 OAuth 2.0。可为分组配置令牌自动刷新，为生产环境设置醒目颜色、写入确认或只读模式。 |
| 流式响应 | SSE 支持在「事件」和「原文」之间切换。接收过程中即可查看心跳和多行数据，或导出已收到的完整原文。 |
| 调试与测试 | 支持 JavaScript 前后置脚本、历史请求重发、响应对比和批量测试。测试结果可导出为 JUnit XML 或 CSV。 |
| 导入与导出 | 支持导入 Postman、OpenAPI、HAR、Insomnia 和 Bruno，导出 cURL 或生成多种语言的请求代码。 |

## 数据与隐私

默认项目位于用户目录下的 `Roundtrip` 文件夹。请求和环境配置使用 TOML 文件，可通过 Git 管理。系统钥匙串中的密钥需在换机后重新填写。

脚本可以读取环境变量和密钥，请只为可信项目启用脚本。Cookie 和历史记录在本机未加密保存，响应内容可能包含令牌。

## 从源码运行

使用最新稳定版 Rust。Windows 需要 Visual Studio 的「使用 C++ 的桌面开发」工具，macOS 需要 Xcode 命令行工具。

```sh
cargo run
```
