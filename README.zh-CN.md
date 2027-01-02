<p align="center">
	<a href="README.md">English</a> | <strong>简体中文</strong>
</p>

<p align="center">
	<img width="150" height="150" src="https://github.com/CapSoftware/Cap/blob/main/apps/desktop-gpui/icons/Square310x310Logo.png" alt="Cap logo">
</p>

<h1 align="center">Cap</h1>

<p align="center">
	美观、易分享的屏幕录制。开源、快速，为希望自己掌控数据的团队而造。
</p>

<p align="center">
	<a href="https://cap.so">官网</a>
	 |
	<a href="https://cap.so/download">下载</a>
	 |
	<a href="https://cap.so/docs">文档</a>
	 |
	<a href="https://cap.so/pricing">定价</a>
	 |
	<a href="https://cap.link/discord">Discord</a>
</p>

<p align="center">
	<a href="https://console.algora.io/org/CapSoftware/bounties?status=open">
		<img src="https://img.shields.io/endpoint?url=https%3A%2F%2Fconsole.algora.io%2Fapi%2Fshields%2FCapSoftware%2Fbounties%3Fstatus%3Dopen" alt="Open bounties">
	</a>
</p>

<img src="https://raw.githubusercontent.com/CapSoftware/Cap/refs/heads/main/apps/web/public/landing-cover.png" alt="Cap app preview">

Cap 是 Loom 的开源替代品。它提供快速屏幕录制、精细的本地编辑、即时分享链接、评论、文字转录、数据分析、团队工作区、自定义域名、自定义 S3 存储，以及在你需要完全掌控时的完整自托管能力。

产品演示、缺陷报告、新人培训、教程、设计评审、工程讲解、异步站会、客户更新——任何「展示出来比再开一个会更快」的场合，都可以用 Cap。

## 为什么选 Cap

- **录制、编辑、分享。** 录下你的屏幕、摄像头和麦克风，然后分享链接或导出成品视频。
- **Instant 模式，主打速度。** 边录边上传，停止录制的瞬间就拿到可分享链接。
- **Studio 模式，主打精细。** 本地录制，用背景、缩放、修剪、字幕和导出控制来打磨。
- **原生桌面应用。** Cap 支持 macOS、Windows 和 Linux，并提供 Web 控制台用于观看、分享和管理录制内容。
- **存储归你所有。** 使用 Cap Cloud、连接你自己的 S3 兼容存储桶、把录制保留在本地，或自托管整个平台。
- **默认注重隐私。** 公开或私密分享、加密码、用自己的域名，或让敏感录制完全不进托管基础设施。
- **异步协作。** 评论、表情反应、文字转录、观看者分析和团队工作区，让反馈始终附着在视频上。
- **Cap AI。** 自动生成标题、摘要、可点击的章节、字幕和文字转录。
- **从 Loom 迁移。** 把现有的 Loom 视频导入 Cap，让你的视频库归于一处。

## 录制模式

| 模式 | 最适合 | 工作方式 |
| --- | --- | --- |
| Instant 模式 | 快速反馈、缺陷报告、异步更新 | Cap 边录边上传，录制一停止就给你分享链接。 |
| Studio 模式 | 产品演示、教程、发布、客户工作 | Cap 本地录制，打开编辑器，让你导出或分享打磨好的视频。 |

## 数据所有权

Cap 为那些不想让自己的录制工作流被锁进黑盒的个人和团队而设计。

- 使用 Cap Cloud，获得最快的托管体验。
- 连接 AWS S3、Cloudflare R2、Backblaze B2、MinIO、Wasabi 或其他 S3 兼容服务商。
- 用你自己的域名提供分享页面。
- 用 Docker Compose 自托管 Cap Web、API、数据库、媒体服务器和对象存储。
- 在 `Settings > Cap Server URL` 中把 Cap 桌面端指向你的自托管实例。

## 快速开始

对大多数用户来说，最快的路径是：

1. 从 [cap.so/download](https://cap.so/download) 下载适用于 macOS、Windows 或 Linux 的 Cap。
2. 登录或创建账号。
3. 选择 Instant 模式或 Studio 模式。
4. 录制你的第一个 Cap。
5. 分享链接、导出文件，或保留在本地。

完整的产品文档在 [cap.so/docs](https://cap.so/docs)。

## 自托管

自托管 Cap Web 最快的方式是 Docker Compose：

```bash
git clone https://github.com/CapSoftware/Cap.git
cd Cap
docker compose up -d
```

Cap 将在 `http://localhost:3000` 可用。

未配置邮件时，一次性登录验证码会出现在服务日志中，在验证页面输入该验证码即可登录：

```bash
docker compose logs cap-web
```

### 部署选项

| 方式 | 最适合 |
| --- | --- |
| Docker Compose | VPS、家庭服务器，以及任何支持 Docker 的主机 |
| [Railway](https://railway.com/new/template/PwpGcf) | 一键托管部署 |
| Coolify | 使用 `docker-compose.coolify.yml` 的自托管 PaaS 部署 |

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/new/template/PwpGcf)

生产环境中，在把部署暴露到互联网之前，请配置公开 URL 并替换默认密钥：

```bash
CAP_URL=https://cap.yourdomain.com
S3_PUBLIC_URL=https://s3.yourdomain.com
```

邮件配置、AI 服务商、SSL、存储、生产加固和故障排查，见[自托管指南](https://cap.so/docs/self-hosting)。

对于位于认证反向代理之后的单所有者实例，所需的共享密钥、代理加固，以及如何在没有内置登录按钮的情况下触发登录，见 [trusted-proxy authentication](docs/trusted-proxy-auth.md)。

## 本地开发

Cap 是一个 Turborepo monorepo。桌面应用是原生 Rust + [GPUI](https://www.gpui.rs/) 界面，Web 应用是 Next.js + Drizzle + MySQL，录制、渲染和导出位于共享的 Rust crate 中。

环境要求：

- Node.js 24 或更新版本
- Bun 1.4.4
- 通过 [rustup](https://rustup.rs) 安装的 Rust。工作区锁定 1.88；桌面应用锁定自己的工具链，rustup 会在首次构建时安装。
- Docker，用于 MySQL、MinIO 和本地服务
- Linux 上还需 `unzip`（`bun run cap-setup` 会调用它解压 ONNX Runtime）；各操作系统完整前置条件见 [CONTRIBUTING.md](CONTRIBUTING.md)

安装并初始化仓库：

```bash
bun install
bun run env-setup
bun run cap-setup
```

常用命令：

| 命令 | 用途 |
| --- | --- |
| `bun run dev` | 启动完整的本地开发栈 |
| `bun run dev:web` | 只启动 Web 应用，不启动桌面应用 |
| `bun run dev:desktop` | 构建并运行桌面应用，在 macOS 上保存时重新构建 |
| `bun run build` | 构建整个工作区 |
| `bun run gpui:build <target>` | 为某个 Rust target triple 构建并打包桌面发行版 |
| `bun run lint` | 运行 Biome lint |
| `bun run format` | 用 Biome 格式化 |
| `bun run typecheck` | 运行 TypeScript 项目引用检查 |
| `cargo test -p <crate>` | 运行某个 crate 的 Rust 测试 |

数据库命令：

| 命令 | 用途 |
| --- | --- |
| `bun run db:generate` | 生成数据库产物 |
| `bun run db:push` | 推送 schema 变更 |
| `bun run db:studio` | 打开 Drizzle Studio |

## 仓库结构

| 路径 | 内容 |
| --- | --- |
| `apps/desktop-gpui` | Cap 桌面应用：原生 Rust + GPUI，支持 macOS、Windows 和 Linux |
| `apps/web` | Next.js Web 应用：营销站、文档、控制台、分享、API 路由和认证 |
| `apps/cli` | Rust CLI |
| `apps/media-server` | Web 应用使用的媒体处理服务 |
| `apps/discord-bot` | Discord 集成 |
| `packages/database` | Drizzle schema 与数据库访问 |
| `packages/ui` | 共享 React UI |
| `packages/web-backend` | 后端服务层 |
| `packages/web-domain` | Web 领域模型与类型 |
| `packages/env` | 环境变量校验 |
| `packages/sdk-embed` | 嵌入 SDK |
| `packages/sdk-recorder` | 录制 SDK |
| `crates/*` | 录制、采集、摄像头、音频、编码、渲染、复用、导出与测试 crate |
| `scripts/*` | 初始化、分析、构建与维护工具 |
| `infra/*` | 基础设施配置 |

Web API 使用 Effect 与 `@effect/platform` HTTP API。桌面端的采集与导出路径由 Rust crate 支撑，以获得快速的录制、渲染和平台专属媒体访问。

## 数据分析

Cap 使用 [Tinybird](https://www.tinybird.co) 做观看者遥测仪表盘。运行分析命令前，先设置 `TINYBIRD_ADMIN_TOKEN` 或 `TINYBIRD_TOKEN`。

| 命令 | 用途 |
| --- | --- |
| `bun run analytics:setup` | 从 `scripts/analytics/tinybird` 部署 Tinybird 数据源与管道 |
| `bun run analytics:check` | 校验 Tinybird 工作区与应用预期一致 |

`analytics:setup` 可能删除已签入分析配置之外的 Tinybird 资源。只对你打算用本仓库管理的工作区使用它。

## 参与贡献

Cap 以公开方式开发。欢迎 issue、pull request、设计反馈、缺陷报告、文档修复和赏金任务。

- 开 pull request 前先读 [CONTRIBUTING.md](CONTRIBUTING.md)。
- 把你的 pull request 标记为 **Ready for review**，以运行适用于你变更的完整引擎与录制检查及性能测试。
- 加入 [Discord](https://cap.link/discord) 社区。
- 在 [Algora](https://console.algora.io/org/CapSoftware/bounties?status=open) 查看开放的赏金任务。

## 许可证

本软件的各部分许可如下：

- `cap-camera*` 与 `scap-*` crate 家族中的代码采用 MIT 许可证。见 [licenses/LICENSE-MIT](https://github.com/CapSoftware/Cap/blob/main/licenses/LICENSE-MIT)。
- 第三方组件采用其所有者提供的原始许可证。
- 上述未提及的所有其他内容，采用 [LICENSE](https://github.com/CapSoftware/Cap/blob/main/LICENSE) 中定义的 AGPLv3 许可证。
