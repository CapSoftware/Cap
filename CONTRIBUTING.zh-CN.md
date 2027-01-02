# Cap 贡献者指南

[English](./CONTRIBUTING.md) | 简体中文

## 简介

### 什么是 Cap？

Cap 是一款开源且注重隐私的 Loom 替代品。它是一款视频消息工具，让你可以在几秒钟内录制、编辑和分享视频。

Cap 的开发仍处于早期阶段，在我们逐步完善本指南的过程中，请多多包涵。

### 本指南是什么？

本指南面向所有希望为 Cap 做出贡献的人。它仍在不断完善中，并将定期更新。

### 我如何做出贡献？

为 Cap 做出贡献的方式有很多。你可以：

- [报告 Bug](https://github.com/CapSoftware/cap/issues/new)
- [提出功能建议（通过 Discord）](https://discord.com/invite/y8gdQ3WRN3)
- 提交 PR

## 运行 Cap

### 开发环境要求

在开始其他任何操作之前，请确保已安装以下内容：

- Node Version 24+
- 通过 [rustup](https://rustup.rs) 安装的 Rust（工作区固定使用 1.88.0；桌面应用固定使用自己的工具链，rustup 会在首次构建时自动安装）
- Bun 1.4.4
- Docker（推荐使用 [OrbStack](https://orbstack.dev/)）

### 通用设置

运行 `bun install`，然后运行 `bun run env-setup` 生成一个根据你的环境配置好的 `.env` 文件。
它会询问你打算运行哪些应用、是否希望使用 Docker 在本地运行 S3（MinIO）和 MySQL，
并允许你按需提供覆盖配置。

接着运行 `bun run cap-setup` 安装 FFmpeg 等原生依赖。

在 Windows 上，必须安装 llvm、clang 和 VCPKG。
在 MacOS 上，必须安装 cmake。
在 Linux 上，必须安装 `unzip`。
`bun run cap-setup` 目前尚不会为你安装这些依赖。

如需同时运行 `@cap/desktop` 和 `@cap/web`，请使用 `bun run dev`。
如只需运行其中一个，请分别使用 `bun run dev:desktop` 或 `bun run dev:web`。

### `@cap/desktop`（桌面应用）

桌面应用位于 `apps/desktop-gpui`。它使用 Rust 原生开发，界面基于 [GPUI](https://www.gpui.rs/)，
其 [README](apps/desktop-gpui/README.md) 介绍了它的构建、打包和更新方式。

`bun run dev:desktop` 会在首次运行时把 Cap 打过补丁的 gpui 检出到本仓库旁边（`../zed-cap`），
然后启动应用。在 macOS 上，它会在保存时重新构建，并在你上次离开的位置重新启动应用（`apps/desktop-gpui/dev.sh`）；
在 Windows 和 Linux 上，它只构建并运行一次应用。首次构建大约需要十分钟。

在 macOS 上从终端运行桌面应用时，
你需要将权限（屏幕录制、麦克风等）授予终端，而不是 Cap 应用。
例如，如果你在 macOS 的 `Terminal.app` 中运行 `bun run dev:desktop`，请将权限授予 `Terminal.app`。

#### 我的录制文件存储在哪里？

开发构建与已安装的 Cap 使用相同的数据目录：
macOS 上为 `~/Library/Application Support/so.cap.desktop/recordings`，
Windows 上为 `%APPDATA%\so.cap.desktop\recordings`，
Linux 上为 `~/.local/share/so.cap.desktop/recordings`。
设置 `CAP_GPUI_APP_DATA_DIR` 可将开发构建的录制文件和设置分开存放。

### `@cap/web`（cap.so 网站）

在运行 `bun run dev` 或 `bun run dev:web` 时，MySQL 数据库和 MinIO S3 服务器也会使用 Docker 运行。
如果你只想运行 `@cap/web` 这个 NextJS 应用，请 `cd` 进入 `./apps/web` 并运行 `bun run dev`。
