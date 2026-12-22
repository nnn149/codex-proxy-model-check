# Codex Proxy Model Check

Codex Proxy RS 管理页插件。手动选择一个现有账号、一个获准访问该账号的 Client Key 和模型，运行鹈鹕动画测试或 Dubias 模型指纹评分。支持同一账号和授权 Key 下选择多个模型，按顺序逐个测试。控制台直接使用宿主主题 Token，自动匹配浅色、深色和自定义配色，采用紧凑表单、状态表格和对比摘要；仍为原生 HTML/CSS/JS，无额外前端依赖。插件本身不创建 Key、不更改账号或调度配置、不会自动发起定时测试或跨账号批量测试。模型调用会产生真实用量。

## 使用

1. 使用支持管理扩展 v2、账号数据和指定账号模型回调的 Codex Proxy RS。构建目标基于官方 Workbench 对应的 SDK 提交 `8c8618aa0f841638262262e3338c115bc075f125`；清单声明 `>=3.33.0, <4.0.0`。实际启用前请在你的宿主版本验证。
2. 在插件管理中上传对应操作系统/架构的 `.tar.gz`，核对来源、版本和 SHA-256。宿主以完整信任模式运行插件，不提供进程权限隔离。发布 GitHub Release 并附上匹配平台的安装包后，也可以在「安装 → GitHub」输入 `owner/repo`；只有源码的仓库不能用于安装。
3. 打开「模型评测」，选择已启用账号和授权 Key。建议在测试环境使用有预算上限的专用 Key；插件不会创建或改写 Key。
4. 「鹈鹕测试」每个选定模型发送一次请求，提示词可编辑、重置。管理页提交任务后短轮询；宿主的维护处理器仅领取用户主动提交的单次任务，通常在 30 秒内开始，执行最长 10 分钟（上游自身期限可能更短）。插件停用或重启会中断任务，结果未知时先查看模型调用记录，不会自动重试。可以直接查看从 HTML 提取的安全 SVG 动画（内嵌 SVG/SMIL 和支持的 CSS 动画）。当前宿主禁止插件内嵌 HTML 页面，故不会执行模型给出的 JS，也不加载外部资源；可以查看、复制原始 HTML。原始源码不可信，请不要直接打开执行。
5. 「指纹检测」每个选定模型最多发出三条采样请求；每次开测前先查 Dubias 官方参考库版本。整轮使用同一份校验过的参考库。更新失败时如有缓存则标记缓存并沿用记录中的版本，否则本轮不会发送采样。相似度是库内排名，不证明模型身份；样本不足时标记不确定。

插件只把本轮评测提示词交给宿主模型执行，不读取账号明文凭据，不向 Dubias 提交样本或账号信息。访问 Dubias 仅用于下载公开参考库。从 v0.1.4 起，「评测历史」由服务端保存，支持分页、完整结果及手动删除。记录保存开始时间、账号和 Client Key 名称/ID（不保存密钥）、请求模型、评测类型、状态、耗时及结果/错误；鹈鹕记录保留提示词和 HTML，可重新使用隔离 SVG 预览。未完成、失败和样本不足也会记录。旧版本只存在页面内存里的记录无法恢复。历史每个存储目录最多保留 10000 条，达到上限时需手动删除，不会自动清空。

在官方 Docker 部署中，历史与指纹缓存保存在 `/app/.runtime/data/nnn149-model-check/` 下，独立于宿主临时解包目录，并使用官方 Compose 已挂载的数据目录，因此刷新浏览器、插件升级或 Docker 重启/重建（保留原数据挂载）不会清空记录。请像备份其他运行数据一样备份此目录；删除运行数据卷会丢失记录。插件外部运行时优先用 `XDG_DATA_HOME`，其次 `~/.local/share`。

v0.1.4 将鹈鹕模型回调改为宿主流式读取与本地有界聚合，避免长回复达到宿主缓冲上限时被误归类为 429。真正的账号限流、并发或预算限制仍由宿主执行，不会自动重试或切换账号。

## Linux x86_64 兼容性

- 使用 `v0.1.1` 或更新版本。之前编译的 `0.1.0` Linux 包依赖 glibc 2.38，不能在 [Codex Proxy RS v3.67.0 的 Debian 12（Bookworm）官方 Docker 镜像](https://github.com/zyycn/codex-proxy-rs/blob/v3.67.0/deploy/Dockerfile#L37-L47)启动。
- 为该镜像发布 Linux x86_64 安装包时，请在 Debian 12 基线上编译，或明确用其 sysroot 交叉链接。用 `readelf --version-info` 确认没有高于 `GLIBC_2.36` 的依赖，并在目标网关验证安装、插件启动和管理桥。

## 编译与测试

- 工具链：Rust 1.99.1；宿主 SDK 和 Dubias SDK 都在 Cargo 文件中固定。
- 后端：`cargo test --locked --manifest-path backend/Cargo.toml`
- 前端：`node --check frontend/app.js` 和 `node frontend-tests/smoke.cjs`。前端测试使用 `frontend-tests/` 中的模拟宿主，不接触真实账号。
- 打包：按[官方 CLI 文档](https://github.com/zyycn/codex-proxy-rs/blob/8c8618aa0f841638262262e3338c115bc075f125/backend/apps/plugin-cli/README.md)安装同一提交的 `cpr-plugin`，运行 `./scripts/package.sh`。将对应架构的包上传到测试网关。
- 账号隔离验收：在测试网关准备两个可区分的授权模拟账号。选择 A，宿主日志应只出现 A；让 A 不可用后重跑，不能走 B。插件 RPC 测试验证了请求只携带 A 且不会发出第二个请求；这不替代宿主部署联调。

## 实现边界

管理桥和 Rust SDK 走宿主授权、账号选择、并发、限额和计费；同时指定 Provider 和账号 ID。插件不模拟官方客户端指纹，不导出令牌，也不绕过上游限制。只发送标准模型推理请求，遇到权限、限流和超时按失败处理。后台不会自动对真实账号发测试请求。

许可证：Apache-2.0。宿主 SDK 示例、RPC 测试示例来自 [Codex Proxy Plugins](https://github.com/zyycn/codex-proxy-plugins)（Apache-2.0）；评分使用 [Dubias](https://github.com/Ikaleio/dubias) Rust SDK（MIT），参考数据按运行时下载，不随安装包分发。鹈鹕动画源自 [Simon Willison 的鹈鹕基准](https://github.com/simonw/pelican-bicycle)。

运行时仅需允许插件主机经 HTTPS 读取 `lm.ikale.io` 的公开参考数据。若生产环境统一走代理，请确保该进程使用可用的 HTTP(S) 代理和正确的系统 CA；本插件不会关闭证书验证。
