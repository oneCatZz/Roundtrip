# Roundtrip

用 Rust 和 GPUI Kit 写的本地 API 客户端，支持 Mac 和 Windows。不用登录，数据都在自己电脑上。

## 下载

在 Releases 页面下载：Windows 是 `setup.exe` 安装程序，会建好开始菜单和桌面快捷方式，不需要管理员权限；Mac 是 `.dmg`，M 系列芯片选 `arm64`，Intel 选 `x64`。安装包没有购买代码签名证书，系统第一次打开时会提示来源未知。

Mac 版用固定的自签名证书签名，升级到新版本后，钥匙串里存的密钥仍然可以直接读取，不会再弹窗询问。

启动时会向 GitHub 查询有没有新版本，有的话在侧边栏底部提示，点一下就下载，核对签名后再点一下重启安装。应用所在的文件夹不能写，或者直接从 `.dmg` 里运行时，改用浏览器下载。不上传数据；可以在设置的“版本”里关掉自动检查，或者手动检查。0.3.0 和更早的版本要手动下载安装一次，之后才能在应用里更新。

维护者：证书以 `.p12` 的 base64 存放在仓库 Secrets `MACOS_CERTIFICATE_P12`、`MACOS_CERTIFICATE_PASSWORD` 中，打包时由 `scripts/import-signing-certificate.sh` 导入临时钥匙串；没有这两个 Secret 时回退为 ad-hoc 签名，推送标签发布时则直接报错。

## 能做什么

- HTTP、GraphQL、WebSocket，分段显示一次往返的耗时。SSE 响应可切换「事件」和「原文」。原文保留心跳、空行和多行数据，超过 2 MiB 后转存临时文件。接收中和断开后都可复制或导出已收到的完整原文（`.sse` 或 `.txt`）。向上翻阅时暂停跟随，滚回底部后恢复。清空、重新发送或关闭标签会释放原文，历史记录不保存事件流
- 多个项目，每个项目有自己的请求和环境变量，在侧边栏底部切换
- 环境变量、鉴权（Bearer、Basic、API Key、OAuth 2.0）、断言和批量测试
- OAuth 2.0 支持客户端凭证和授权码（带 PKCE，在浏览器里登录），令牌存在系统钥匙串，过期自动刷新
- 右键分组可以设置基础地址、公共请求头和鉴权，里面的请求和下级分组都会用到，单个请求可以覆盖
- 断言可以比较大小、匹配正则、检查类型和长度，在响应体里右键一个值就能生成断言或提取规则；批量测试可以只跑一个分组、失败重试、只重跑失败的，结果导出成 JUnit XML 或 CSV
- 每个请求可以写备注，和请求存在同一个文件里；侧边栏里拖动请求可以排序或换分组
- 输入名称的开头就会联想当前环境的变量和内置函数，比如 `{{uuid.v4}}`、`{{time.unix}}`，地址、参数、请求头、鉴权和请求体里都能用；写好的会标出来，鼠标放上去能看到内容。函数每次发送重新算
- 签名和编码：`{{md5(app_id, time.unix, secret)}}` 会把几个参数连起来再算，另外有 `sha256`、`hmac.sha256(key, text)`、`base64.encode`、`url.encode` 等。参数可以是变量、带引号的文字或别的函数，JSON 里用单引号；`request.body` 是这次的文本请求体，`time.*` 和 `nonce` 在一次发送里不变
- 填请求头时联想常用的名称和值，也可以从下拉里选
- 从响应里提取值存成变量，比如登录后的令牌，别的请求直接引用；批量测试时先发提取变量的，再发用到它的
- 自动跟随重定向，列出经过的每一步；Cookie 按项目保存、自动带上，可以查看和清除
- 代理可以跟随系统或手动填写（HTTP、SOCKS5），不支持自动配置脚本（PAC）；可以信任自己的证书，或者让某个项目不检查证书；超时时间可以统一设置，也可以单个请求设置
- 历史记录留着当时的请求和响应，可以查看、重新发送，或者对比两次响应；按项目保存在本机，关掉程序也还在。每个项目最多 500 条、内容最多 1 GB，超过就从最早的清起，也可以手动清空；删除请求会一起删掉它的记录
- 导入 cURL、Postman 集合、OpenAPI（JSON / YAML）、HAR、Insomnia 导出的文件、Bruno 导出的 JSON 或单个 `.bru` 文件；导出 cURL，或者生成 JavaScript、Python、Go、Java、Rust、PHP 代码。焦点不在输入框里时，直接按 `Ctrl+V`（Mac 是 `⌘V`）就能导入剪贴板里的 cURL
- 请求体可选 JSON、XML、urlencoded 表单、multipart 表单（可传文件）或单个文件，Content-Type 自动带上；JSON 会标出语法错误，可以格式化，也可以写 `//` 和 `/* */` 注释，发送时会去掉
- 响应按格式化、表格、原文、十六进制或图片查看，可以存到本地；单个响应最大 1 GB，超过 8 MB 的先放在临时文件里，关掉就删除。超过 2 MB 或单行很长的文本换成只读列表显示，不能选中其中一段，可以整个复制或保存
- 在响应里搜索（`Ctrl+F`，Mac 是 `⌘F`），或者输入 `$.data[*].id` 这样的路径只看其中一部分
- 连接会复用，自动解压 gzip、deflate 和 br
- 内置 GPUI Kit 官方仓库的全部主题（Apache-2.0），也可以自定义颜色；界面字体和代码字体分开设置，中英文界面
- Windows 上关闭窗口会收进托盘，右键托盘图标可以退出

## 分组鉴权和请求保护

悬停在左侧分组名称上，点设置按钮，或在请求的「鉴权」页打开「分组设置」。未分类的请求需先移入分组。「请求头」页会标出公共请求头的来源，可以覆盖、禁用或恢复继承。鉴权生成的请求头请在「鉴权」页修改。

分组选择 Bearer Token，令牌填 `{{token}}`，开启自动刷新，选择已保存的 HTTP 登录接口，填写提取路径（默认 `$.data.access_token`）。登录接口应能独立发送，自动登录会跳过它的脚本和继承鉴权。移动或重命名登录接口后请重新选择。刷新配置仅保存在本机。

继承该鉴权的 GET、HEAD、OPTIONS 请求遇到空令牌时先登录。已有令牌时，HTTP 状态码或响应 JSON 的 `code` 为 401 会触发登录和一次重发。写请求不会自动重放。OAuth 2.0 仍使用自身的令牌流程。

「环境变量」页可分别设置颜色和请求保护。名称含「生产」「线上」或独立单词 `prod`、`production`、`prd`、`live` 的环境默认标红，写入和可能自动登录的请求需确认。只读模式允许 GET、HEAD、OPTIONS，关闭分组 Bearer 自动登录。保护按请求方法判断，无法识别服务端通过 GET 修改数据的行为。

## JavaScript 脚本

HTTP 和 GraphQL 请求的「脚本」页可编辑前置、后置脚本。脚本可以访问当前环境的密钥，仅在审阅项目内容后开启信任。请求脚本保存在请求文件中，分组脚本与信任设置留在本机。请勿在脚本中写入或打印密钥。

前置脚本从最外层分组运行到当前请求，在替换变量前修改本次请求。请求头和查询参数支持 `get` 和 `set`。

```js
rt.request.headers.set("X-Request-ID", rt.uuid())
rt.request.params.set("time", Date.now())
```

后置脚本按相反顺序执行。可通过 `rt.response.status`、`header(name)`、`json()` 和 `text()` 读取响应。用 `rt.env.get(name)` 和 `rt.env.set(name, value)` 读写环境变量。

```js
rt.test("HTTP OK", () => rt.expect(rt.response.status).toEqual(200))
rt.env.set("orderId", rt.response.json().data.id)
console.log(rt.response.status)
```

脚本同步执行，每阶段有 1 秒执行时限和 32 MiB 引擎内存上限。前置脚本出错会中止发送，后置脚本失败会保留响应并记为断言失败。后置脚本只处理不超过 4 MiB 的非流式响应。导出代码和 cURL 时不执行脚本。

## 文件放在哪里

每个项目是一个文件夹。第一个项目默认在用户目录的 `Roundtrip` 文件夹，新建的项目放在 `Roundtrip/projects` 里，也可以把任意文件夹添加为项目：

    Roundtrip/
      environments.toml        环境变量
      collections/订单/订单列表.toml   每个请求一个文件
      collections/订单/.group.toml     分组的公共设置，没有设置就没有这个文件

整个文件夹可以直接放进 Git。密钥存在系统钥匙串，文件里只有名字；换电脑后需要重新填一次。

Cookie 和历史记录不在项目文件夹里，存在本机配置目录的 `cookies` 和 `history` 文件夹，没有加密，只有当前用户能读。历史记录里，发出的请求会把密钥、Cookie 和 Authorization 换成 `••••••`；响应按原样保存，里面如果有令牌也会留着。

## 还没有

gRPC、Mock、接口文档。请求不支持 HTTP/2。

## 从源码运行

先把 Rust 升到最新稳定版（1.97 不够），再运行：

    rustup update stable
    cargo run

macOS 需要 Xcode 命令行工具，Windows 需要 Visual Studio 生成工具里的“使用 C++ 的桌面开发”。如果编译器崩溃，先设置环境变量 `RUST_MIN_STACK=67108864`。

Mac 上可以直接编译、签名并安装到 `/Applications`，然后重新打开：

    scripts/install.sh

签名默认使用钥匙串里的 `Copied Code Signing`，和发布版是同一张证书，本地版和下载版互相覆盖后不用重新授权钥匙串；可以用环境变量 `ROUNDTRIP_SIGN_IDENTITY` 换成别的身份。脚本只替换 Bundle ID 为 `io.github.onecatzz.roundtrip` 的应用。

## 代码

| 文件 | 内容 |
|---|---|
| `app.rs` | 状态和操作 |
| `shell.rs` `request.rs` `response.rs` `pages.rs` `projects.rs` `settings.rs` | 界面 |
| `http.rs` `body.rs` | HTTP、WebSocket、SSE 客户端，响应体的存放 |
| `net.rs` `cookies.rs` `history.rs` | 代理和证书、Cookie、历史记录 |
| `lines.rs` | 大文本的显示和搜索，JSON 排版和筛选 |
| `model.rs` `store.rs` `secrets.rs` | 接口模型、文件读写、钥匙串 |
| `funcs.rs` `oauth.rs` | 内置函数、OAuth 2.0 |
| `import.rs` `foreign.rs` `codegen.rs` `report.rs` | 导入和导出、生成代码、测试结果 |
| `update.rs` | 检查、下载和安装更新 |
| `theme.rs` `i18n.rs` `en.txt` | 配色字体、界面语言 |
| `demo.rs` | 测试用的本机服务，不进正式程序 |

`driver` 功能只用于自动化检查，发布时不要打开。

## 发布新版本

改 `Cargo.toml` 里的 `version`，提交后推送同名标签（例如 `v0.2.0`），GitHub Actions 会打包并发布到 Releases。

第一次发布前运行一次 `scripts/create-update-key.sh`：它生成应用内更新用的签名密钥，把私钥存进仓库 Secrets `UPDATE_SIGNING_KEY`，公钥写进 `assets/update-key.pem`，公钥要提交。私钥要另外备份，丢了以后，已经装好的版本就不能在应用里更新了。
