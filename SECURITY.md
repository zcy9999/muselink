# 安全策略 / Security Policy

## 支持的版本 / Supported Versions

安全修复仅针对最新发布的稳定版本提供。

Security updates are provided for the latest released version.

| 版本 / Version | 是否支持 / Supported |
| --- | --- |
| `0.6.x`（最新 / Latest） | ✅ |
| `< 0.6.0` | ❌ |

## 安全架构摘要 / Security Architecture Summary

- **官方自定义连接器接入，零账号接触 / Official custom connector, zero Muse account credentials**: 经 Muse 官方 Custom Connector 接入，不保存 Muse 账号、密码或登录会话，不模拟登录，也不调用非官方接口。
- **按暴露面可选零公网暴露 / Exposure-aware endpoints**: 支持仅 Tailnet 内网可达的 Tailscale Serve，以及需令牌鉴权的 Tailscale Funnel / Cloudflare 命名隧道。
- **文件句柄与敏感路径防护 / OS-handle & sensitive-path protection**: 读写均经打开后的 OS 内核句柄复核，默认屏蔽私钥、凭证目录、浏览器凭据库及 `remote-approval.json`。
- **macOS 挂载卷 / Mounted volumes** 系统盘授权不包含 `/Volumes` 下的挂载卷。新版文件接口单独验证目录对象和卷身份，失联保留配置，身份不符需重新选择。网络共享只保存来源摘要，不存储挂载凭证，服务器端文件替换和并发修改仍取决于共享服务。外置卷和网络卷不可用作命令工作目录。Seatbelt 同时保护工作区的 `.git/config`。重新确认同一路径的替换目录时，撤销受影响的限时免审批，清理该目录的会话与待审批任务。
  - Mac volume grants bind the folder to its filesystem identity. A local UUID is preferred. Shares use a digest of mount source and session metadata. Reconnection can require confirmation. File grants do not establish trust in a remote server or authorize command workspaces on mounted volumes.
- **三平台原生写受限命令沙箱 / Cross-platform write-restricted command sandboxes**: 命令执行默认关闭；开启后在 Windows（`WRITE_RESTRICTED` 受限令牌 + 工作区派生 SID + `.git` 守卫句柄）、Linux（优先 `bubblewrap`，不可用时回退内核原生 Landlock LSM ≥ 5.13）与 macOS（内置 Seatbelt / `sandbox-exec`）写受限沙箱中运行，锁定 `.git/hooks` 并剥离敏感环境变量；任一平台沙箱不可用时严格 fail-closed 拒绝执行，绝不静默降级无沙箱。保存的开启偏好不代表运行时可用；启动时探测沙箱，重新开启、手动重检或明确的后端启动故障会更新缓存。迟到的检测结果不会覆盖新结果，命令不会自动重跑，检测失败时立即停止执行并隐藏命令工具。
- **带外隔离远程审批 / Out-of-band remote approval (`/approval`)**: 默认关闭（404）；拒绝 `Authorization` 头，使 Muse `mfa_` 令牌与审批台 `HttpOnly; SameSite=Strict` 会话 Cookie（`mas_`）严格双向隔离；配对码仅存内存 3 分钟单次有效，所有写请求校验 `X-MuseLink-CSRF` + 同源头，支持 100,000 次迭代加盐独立 PIN 锁与 L1 令牌紧急停用，严禁远程扩大本机授权目录。
- **零持久化限时免审批 / Memory-only timed auto-approve**: 桌面与远程网页按授权实例 ID 收回。服务端在同一临界区核对到期时间和授权 ID，仅对实际收回的令牌执行可选的任务中止和会话清理。空选择不产生收回操作。档位 2（沙箱内免审批）最长 7 天（超过 24 小时需等待并重新输入天数，远程端校验已配置的 PIN），档位 3（完全放行）严格维持单令牌单次开启且最长 24 小时；全部仅存内存，重启/更新/暂停/停用立即清空，全程双时钟到期校验并审计。
- **限时授权确认 / Timed grant confirmation** 服务端核对本次启动标识、所选令牌及可执行目录的版本和原授权实例。任一项不匹配时整批拒绝，远程页面需刷新后重新确认。授权时长仍按整数秒校验。 The host checks the service run, each selected token and its permitted command directories, and the grant being replaced. Missing or stale confirmation data rejects the entire remote request with HTTP 409. Refresh the page and confirm again. Durations remain in whole seconds.
- **到期与状态同步 / Expiry and ordering** 待审批、项目会话与限时授权以单调时钟和系统时间中先到的期限为准。远程倒计时使用主机时间，客户端丢弃迟到的旧状态。 The host checks both deadlines before granting access. Clients reject stale snapshots within each service run and login.
- **日志与分页 / Logs and pagination** 局部清理要求令牌表可信，按 ID 核对并在替换前复核版本，名称不作为删除依据。归档预览与分块保存共用一次读取，清理后失效。混合搜索逐页核对身份、授权与索引，游标只能使用一次。 Partial cleanup requires a verified token store and stable IDs. Mixed search cursors are single-use, expire within five minutes and are bound to the query, principal, permissions, roots and index generations. Each result is rechecked before return.

## 报告安全漏洞 / Reporting a Vulnerability

**请勿通过公开 GitHub Issue 披露安全漏洞**，尤其是涉及权限边界绕过、路径逃逸、写受限沙箱绕过、远程审批会话/CSRF 绕过、令牌泄露或本地提权的问题。

请通过以下方式私下提交：

- 使用本仓库的 [GitHub Security Advisories](https://github.com/Aenvo/MuseLink/security/advisories/new)（推荐）提交私密漏洞报告。

提交报告时，请尽量提供：

1. 受影响的 MuseLink 版本与操作系统版本（Windows / Linux / macOS）。
2. 最小复现步骤、触发条件与预期/实际行为。
3. 请先脱敏真实令牌（`mfa_*`）、远程审批会话（`mas_*`）、隧道域名与个人文件路径。

收到报告后会尽快确认并在修复发布后协调公开说明。

---

**Please do not disclose security vulnerabilities in public GitHub Issues**, especially issues involving file access scope bypasses, symlink/junction escapes, write-restricted sandbox escapes, remote approval session/CSRF bypasses, token exposure, or local privilege escalation.

Please report vulnerabilities privately via:

- [GitHub Security Advisories](https://github.com/Aenvo/MuseLink/security/advisories/new) (preferred)

When submitting a report, please include:

1. Affected MuseLink version and OS version (Windows / Linux / macOS).
2. Minimal reproduction steps, prerequisites, and expected vs. actual behavior.
3. Redacted logs only — never include real `mfa_*` tokens, `mas_*` approval cookies, private tunnel hostnames, or sensitive personal paths.

We will acknowledge your report as soon as possible and coordinate disclosure once a fix is released.
