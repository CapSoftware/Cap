[English](README.md) | 简体中文

<p align="center">
	<img width="150" height="150" src="https://github.com/CapSoftware/Cap/blob/main/apps/desktop-gpui/icons/Square310x310Logo.png" alt="Cap logo">
</p>

<h1 align="center">Cap</h1>

<p align="center">
	精美、可分享的屏幕录制。开源、快速，专为希望掌控自己数据的团队而打造。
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

Cap 是 Loom 的开源替代品。它提供快速的屏幕录制、精细的本地编辑、即时分享链接、评论、文字转录、数据分析、团队工作区、自定义域名、自定义 S3 存储，以及在你需要完全掌控时可用的完整自托管功能。

你可以用 Cap 做产品演示、缺陷报告、新手引导、教程、设计评审、工程讲解、异步站会、客户更新，以及任何「展示工作比再开一个会更快」的场合。

## 为什么选择 Cap

- **录制、编辑、分享。** 录制你的屏幕、摄像头和麦克风，然后分享链接或导出成片视频。
- **Instant Mode，追求速度。** 边录制边上传，录制一停止就能拿到可分享的链接。
- **Studio Mode，追求精致。** 本地录制，用背景、缩放、裁剪、字幕和导出控制来编辑。
- **原生桌面应用。** Cap 可在 macOS、Windows 和 Linux 上运行，并配有用于查看、分享和管理录制的 Web 控制台。
- **掌控你的存储。** 使用 Cap Cloud、连接你自己的 S3 兼容存储桶、把录制保存在本地，或自托管整个平台。
- **默认注重隐私。** 公开或私密分享、添加密码、使用你自己的域名，或让敏感录制远离托管基础设施。
- **异步协作。** 评论、表情回应、文字转录、观看者分析和团队工作区，让反馈始终附着在视频上。
- **Cap AI。** 自动生成标题、摘要、可点击的章节、字幕和文字转录。
- **从 Loom 迁移。** 把已有的 Loom 视频导入 Cap，让你的资料库集中在一处。

## 录制模式

| 模式 | 最适合 | 工作方式 |
| --- | --- | --- |
| Instant Mode | 快速反馈、缺陷报告、异步更新 | Cap 边录制边上传，录制一停止就给你一个分享链接。 |
| Studio Mode | 产品演示、教程、产品发布、客户工作 | Cap 本地录制，打开编辑器，让你导出或分享精修后的视频。 |

## 数据所有权

Cap 专为不想让录制工作流被锁进黑盒的个人和团队而设计。

- 使用 Cap Cloud，获得最快的托管体验。
- 连接 AWS S3、Cloudflare R2、Backblaze B2、MinIO、Wasabi 或其他 S3 兼容服务商。
- 用你自己的域名提供分享页面。
- 用 Docker Compose 自托管 Cap Web、API、数据库、媒体服务器和对象存储。
- 在 `Settings > Cap Server URL` 中把 Cap Desktop 指向你自托管的实例。

## 快速开始

对大多数用户来说，最快的路径是：

1. 从 [cap.so/download](https://cap.so/download) 下载适用于 macOS、Windows 或 Linux 的 Cap。
2. 登录或创建账号。
3. 选择 Instant Mode 或 Studio Mode。
4. 录制你的第一个 Cap。
5. 分享链接、导出文件，或保存在本地。

完整的产品文档在 [cap.so/docs](https://cap.so/docs)。

## 自托管

自托管 Cap Web 最快的方式是 Docker Compose：

```bash
git clone https://github.com/CapSoftware/Cap.git
cd Cap
docker compose up -d
```

Cap 将可在 `http://localhost:3000` 访问。

当未配置邮箱时，登录链接会出现在服务日志中：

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

对于生产环境，在把部署暴露到互联网之前，请配置公开 URL 并替换默认密钥：

```bash
CAP_URL=https://cap.yourdomain.com
S3_PUBLIC_URL=https://s3.yourdomain.com
```

邮箱设置、AI 服务商、SSL、存储、生产环境加固和故障排查，请参阅[自托管指南](https://cap.so/docs/self-hosting)。

对于位于身份验证反向代理之后的单所有者实例，所需的共享密钥、代理加固，以及如何在没有内置登录按钮的情况下触发登录，请参阅
[可信代理身份验证](docs/trusted-proxy-auth.md)。

## 本地开发

Cap 是一个 Turborepo 单体仓库。桌面应用是原生 Rust，界面使用 [GPUI](https://www.gpui.rs/)；Web 应用是 Next.js，使用 Drizzle 和 MySQL；录制、渲染和导出位于共享的 Rust crate 中。

环境要求：

- Node.js 24 或更高版本
- Bun 1.4.4
- 通过 [rustup](https://rustup.rs) 安装的 Rust。工作区锁定 1.88；桌面应用锁定自己的工具链，rustup 会在首次构建时安装它。
- 用于 MySQL、MinIO 和本地服务的 Docker

安装并设置仓库：

```bash
bun install
bun run env-setup
bun run cap-setup
```

常用命令：

| 命令 | 用途 |
| --- | --- |
| `bun run dev` | 启动完整的本地开发栈 |
| `bun run dev:web` | 启动 Web 应用，不启动桌面应用 |
| `bun run dev:desktop` | 构建并运行桌面应用，在 macOS 上保存时重新构建 |
| `bun run build` | 构建工作区 |
| `bun run gpui:build <target>` | 为 Rust target triple 构建并打包桌面发布版 |
| `bun run lint` | 运行 Biome lint |
| `bun run format` | 用 Biome 格式化 |
| `bun run typecheck` | 运行 TypeScript 项目引用检查 |
| `cargo test -p <crate>` | 运行某个 crate 的 Rust 测试 |

数据库命令：

| 命令 | 用途 |
| --- | --- |
| `bun run db:generate` | 生成数据库工件 |
| `bun run db:push` | 推送架构变更 |
| `bun run db:studio` | 打开 Drizzle Studio |

## 仓库结构

| 路径 | 存放内容 |
| --- | --- |
| `apps/desktop-gpui` | Cap 桌面应用：适用于 macOS、Windows 和 Linux 的原生 Rust 和 GPUI |
| `apps/web` | Next.js Web 应用，用于营销、文档、控制台、分享、API 路由和身份验证 |
| `apps/cli` | Rust CLI |
| `apps/media-server` | Web 应用使用的媒体处理服务 |
| `apps/discord-bot` | Discord 集成 |
| `packages/database` | Drizzle 架构和数据库访问 |
| `packages/ui` | 共享的 React UI |
| `packages/web-backend` | 后端服务层 |
| `packages/web-domain` | Web 领域模型和类型 |
| `packages/env` | 环境验证 |
| `packages/sdk-embed` | 嵌入 SDK |
| `packages/sdk-recorder` | 录制 SDK |
| `crates/*` | 录制、捕获、摄像头、音频、编码、渲染、复用、导出和测试 crate |
| `scripts/*` | 设置、分析、构建和维护工具 |
| `infra/*` | 基础设施配置 |

Web API 使用 Effect 和 `@effect/platform` HTTP API。桌面捕获和导出路径由 Rust crate 支撑，以实现快速的录制、渲染和平台特定的媒体访问。

## 数据分析

Cap 使用 [Tinybird](https://www.tinybird.co) 做观看者遥测控制台。在运行分析命令之前，设置 `TINYBIRD_ADMIN_TOKEN` 或 `TINYBIRD_TOKEN`。

| 命令 | 用途 |
| --- | --- |
| `bun run analytics:setup` | 从 `scripts/analytics/tinybird` 部署 Tinybird 数据源和管道 |
| `bun run analytics:check` | 验证 Tinybird 工作区与应用预期一致 |

`analytics:setup` 可能会删除已签入分析配置之外的 Tinybird 资源。只对你打算从这个仓库管理的工作区使用它。

## 参与贡献

Cap 是公开构建的。欢迎 Issue、Pull Request、设计反馈、缺陷报告、文档修复和赏金任务。

- 在打开 Pull Request 之前，先阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。
- 把你的 Pull Request 标记为 **Ready for review**，以运行适用于你的变更的完整引擎和录制检查以及性能测试。
- 在 [Discord](https://cap.link/discord) 加入社区。
- 在 [Algora](https://console.algora.io/org/CapSoftware/bounties?status=open) 查看开放的赏金任务。

## 许可证

本软件的各部分按如下方式授权：

- `cap-camera*` 和 `scap-*` crate 家族中的代码采用 MIT 许可证。见 [licenses/LICENSE-MIT](https://github.com/CapSoftware/Cap/blob/main/licenses/LICENSE-MIT)。
- 第三方组件采用其所有者提供的原始许可证。
- 上面未提及的所有其他内容，均按 [LICENSE](https://github.com/CapSoftware/Cap/blob/main/LICENSE) 中定义的 AGPLv3 许可证提供。
