# cap CLI

[English](./README.md) | 简体中文

从命令行操控 Cap 屏幕录制。`cap` 二进制文件专为自动化和 AI
编程智能体（Claude Code、Codex、OpenCode、Cursor）打造：每条命令都输出 JSON，错误信息
机器可读，录制具有明确的开始/停止生命周期。

## 安装

- **从 Cap Desktop 安装：**“设置 → MCP & CLI → 安装 CLI”（会将内置的二进制文件链接到你的 PATH）。
- **通过脚本安装：**`curl -fsSL https://cap.so/install-cli.sh | sh`（Windows PowerShell：`irm https://cap.so/install-cli.ps1 | iex`；命令提示符：`curl.exe -fsSL https://cap.so/install-cli.cmd -o "%TEMP%\cap-install-cli.cmd" && "%TEMP%\cap-install-cli.cmd"`）。如果尚未安装 Cap Desktop，脚本会先下载并安装它。

桌面应用与 CLI 共用同一个二进制文件，因此 CLI 始终与已安装的应用保持同步。

## 智能体集成

现成的技能位于 [`skill/cap/SKILL.md`](./skill/cap/SKILL.md)。对于 Codex、Claude Code 或 Cursor，
请只为其中一个当前使用的智能体同时安装该技能和本地 MCP 服务器：

```sh
cap agents install --target <codex|claude|cursor> --component all --dry-run --json
cap agents install --target <codex|claude|cursor> --component all --yes --json
```

两条命令中使用同一个具体目标。安装程序会写入全局 Cap 技能，并合并一条本地
`cap mcp serve` 配置项，同时不会替换无关的智能体配置。安装完成后请重启智能体，
以便新会话加载这两个组件。该技能会始终优先通过 MCP 或 CLI 处理 Cap 任务，再考虑
浏览器自动化或 computer-use 工具，而命令的具体细节以 `cap guide --json` 为准。

OpenCode 以及其他支持 shell 的智能体可以直接使用 CLI。对于支持 stdio MCP 服务器的客户端，
请按照智能体设置文档合并其中记录的本地 MCP 配置项。

## 输出约定（请先阅读）

- 为**任意**命令传入 `--json`（全局参数），即可在 **stdout** 上获得机器可读的 JSON。命令自带的
  `--format json` 同样可用；`--json` 是不受参数顺序影响的快捷方式（`cap --json targets` 和
  `cap targets --json` 均可）。
- **stdout** 是权威结果。**stderr** 是人类可读的日志，失败时还会输出最后一行
  `error: <message>`。
- 失败时以**非零**状态码退出。在 `--json` 模式下，最后输出的对象/事件带有一个 `error` 字符串字段，
  因此只需检查 `"error" in obj` 就能判断所有命令是否失败。clap 的用法/解析错误以退出码 `2` 退出。
- `record` 和 `export` 会在 stdout 上流式输出**换行分隔的 JSON（NDJSON）**事件。
- 随时可通过 **`cap guide --json`** 获取完整的机器可读契约。

## 身份验证

`cap upload` 会**复用 Cap Desktop 已保存的登录状态**来自动认证——只要用户已登录桌面应用，
就无需获取或设置密钥。可用 `cap auth status --json` 检查
（`{"authenticated":true,"source":"desktop","server":"…","userId":"…"}`）；它绝不会打印密钥。

对于无头/CI 环境（或需要覆盖时），请在设置中获取 Cap 认证密钥并设置 `CAP_API_KEY`。目标服务器
取自 `CAP_SERVER_URL`，其次为 Cap Desktop 配置的服务器，最后为 `https://cap.so`。

## 环境变量

| 变量                        | 使用方                                                                                                                       | 备注                                                                                 |
| --------------------------- | ---------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| `CAP_DISABLE_STORED_AUTH`   | 设为 `1` 可忽略已保存的登录和视频授权，并阻止凭据变更。此时只能使用环境变量中的凭据。 |
| `CAP_API_KEY`               | `upload`                                                                                                                     | 用 Cap 认证密钥（设置）覆盖认证。已登录 Cap Desktop 时为可选项。 |
| `CAP_SERVER_URL`            | `upload`                                                                                                                     | Cap 服务器基础 URL。默认为 Cap Desktop 的服务器，否则为 `https://cap.so`。         |
| `CAP_NO_MODIFY_PATH`        | `desktop install-cli`                                                                                                        | 设置后将跳过对 shell 配置文件 / 用户 PATH 的修改。                                       |
| `CAP_DESKTOP_FORCE_INSTALL` | `install-cli.sh`, `install-cli.ps1`                                                                                          | 强制安装脚本在链接 CLI 之前替换 Cap Desktop。             |

## 使用本地智能体录制和编辑

在 Cap Desktop 中打开**设置 → MCP & CLI**。选择**录制**、**编辑**或**录制和编辑**，
开启你的智能体并重启它。只向你信任、可以访问屏幕、摄像头和麦克风的智能体授予录制权限。
编辑功能可能会暴露本地文件和视频帧。关闭开关并重启智能体，即可只保留云端工具。

对于未列出的客户端，请选择**其他智能体 → 设置**。选择访问级别，然后复制 JSON、TOML
或单独的命令和参数。**测试服务器**会验证内置的 MCP 服务器及其工具列表。重启你的客户端
并列出其工具，以检查连接。

手动 stdio 配置时，运行 `cap mcp serve`：`--studio=capture` 用于录制，
`--studio=edit` 用于编辑，`--studio` 用于两者。所有模式都保留云端工具。不加该参数时，
只有云端工具可用。安装程序在上述两条命令中都接受 `--studio`，以启用完整的本地访问。
本地操作无需登录 Cap，并遵循操作系统的设备权限。

| 任务                   | 本地 MCP 工具                                                             |
| ---------------------- | ------------------------------------------------------------------------- |
| 检查权限并查找目标     | `studio_doctor`, `studio_targets`, `studio_screenshot`                    |
| 录制并完成             | `studio_record_start`, `studio_record_status`, `studio_record_stop`       |
| 查找项目并规划剪切     | `studio_projects`, `studio_validate`, `studio_inspect`, `studio_activity` |
| 发现特效并编辑         | `studio_effects`, `studio_asset`, `studio_edit`, `studio_undo`            |
| 检查帧、渲染并分享     | `studio_frame`, `studio_export`, `studio_export_status`, `studio_upload`  |

MCP 使用绝对路径。帧和截图调用会直接返回 PNG 图像。窗口录制使用隔离捕获，不包含键盘和光标事件。
屏幕录制可以包含光标。MCP 会跳过桌面自动化，并默认将录制时长限制为 600 秒，除非你设置
`duration_seconds`。即使超过时限，也要用 `studio_record_stop` 收集结果。耗时超过十秒的导出会返回
一个正在运行的任务。在同一连接上使用其 `exportId` 调用 `studio_export_status`，直到返回 `Completed`。
上传需要对完成的 MP4 另行确认。

### 录制被遮挡的窗口

```sh
cap doctor --json
cap targets windows --json
cap record start --window "$WINDOW_ID" --window-only --detach --duration 120 --no-automations --path demo.cap --json
cap record stop --id "$RECORDING_ID" --json
cap project validate demo.cap --json
```

检查 `captureReady`，选择带有 `supportsWindowOnly` 的窗口，然后使用它的 `id`。保持窗口
打开且不要最小化。等待收到 `started` 后再执行第一个操作。使用返回的 `recordingId` 停止录制。
检查 `recordingMetaExists` 和 `valid`。录制器可以在任意目标上以后台分离方式运行。
对于被其他应用遮挡的窗口，`--window-only` 会选择隔离捕获路径。Wayland 无法保证无人值守时
按 ID 选择窗口。macOS 会从普通尺寸隔离窗口的每条边裁掉八个点，以去除圆角。请从
`project inspect` 读取实际录制的尺寸。

要录制某个区域，请传入 `--screen "$SCREEN_ID" --area 80,100,1280,720`。数值为 x、y、宽度和
高度，使用该屏幕左上角起算的逻辑单位。摄像头录制请使用
`--camera-only --camera "$DEVICE_ID"`。麦克风和系统音频需要主动开启。系统音频可能包含其他应用的声音。

### 编辑并检查帧

```sh
cap project inspect demo.cap --json
cap project activity demo.cap --json
cap project frame demo.cap --samples 9 --fps 30 --output overview.png --json
cap project effects --track zoomSegments --json
```

使用 `inspect` 返回的修订版本（revision）来防止并发修改。编辑项目前请关闭桌面编辑器。
下面的示例至少需要三秒的素材。

```sh
changes='{"set":{"background":{"padding":8}},"append":{"zoomSegments":[{"start":1,"end":3,"amount":1.5,"mode":{"manual":{"x":0.65,"y":0.4}}}]}}'
cap project edit demo.cap --changes-json "$changes" --if-revision "$REVISION" --dry-run --json
cap project edit demo.cap --changes-json "$changes" --if-revision "$REVISION" --json
cap project frame demo.cap --frame 60 --fps 30 --resolution 1920x1080 --output check.png --json
cap export demo.cap --no-recovery --fps 30 --resolution 1920x1080 --output final.mp4 --json
```

在 `project frame` 和 `export` 上都可使用 `--enhance-screen`，以预览并渲染更清晰的屏幕细节。
对应的 MCP 选项是 `enhance_screen`。此设置只对本次请求的渲染生效。

较长的编辑请使用 `--stdin` 或 `--changes-file edits.json`。Cap 会依次应用 `set`、`update`、`remove`，
最后是 `append`。对象会合并，数组会替换。使用 `set.timeline.segments` 来剪切、调整片段顺序
和速度。片段使用源时间（秒）。输出特效在剪切后保留其时间戳。请在同一个编辑中调整它们。
`cap project undo demo.cap --if-revision "$SAVED_REVISION" --json` 会恢复
之前的配置，但导入的素材会保留在原处。

运行 `cap project effects --json` 可查看示例，传入 `--track` 可查看详情。使用
`cap project asset demo.cap logo.png --json` 将图片或音频文件复制到项目中。
在轨道中使用返回的路径。`project frame` 接受从 0 开始的帧索引或 `--time`（单位为秒）。
用 `--samples 9` 浏览整个编辑，或用 `--frames 28,29,30,31` 检查某个剪切点。
两者都会返回由 2 到 16 帧组成的缩略图拼版。JSON 按从左到右、
从上到下的顺序列出每格的时序。可选的 `--source` 视图会显示剪切和遮挡处理之前的素材。Studio 项目
支持编辑。已完成的 Instant 录制支持访问帧以及在不指定渲染选项的情况下复制 MP4。MCP 始终跳过
录制修复。在 CLI 中使用 `--no-recovery` 可获得相同行为。

在 macOS 上，不带摄像头的 Studio 前台 `cap record start --duration <seconds> --json` 也会在其 `stopped` 事件中报告
`screenFrames`：录制期间在屏幕上显示的帧数（`displayed`）、由屏幕捕获交付的帧数、
交给编码器的帧数、写入文件的帧数（`written`），以及在捕获中、编码器之前和编码器中丢失的帧数
（其中包括写入器无法写入磁盘的帧）。

### 磁盘空间不足

`cap record` 会像 Cap Desktop 一样监视录制所在驱动器的可用空间。当可用空间为 512 MB 或更少时，
它会拒绝开始录制；空间不足时会发出 `{"type":"storage","status":"low",...}` 事件。在保存
将不再放得下之前，它会自行停止，保存已经捕获的所有内容，发出带
`"reason":"lowStorage"` 的 `stopped` 事件，然后发出带 `"code":"lowStorage"` 的 `error` 事件，并以状态码 `3` 退出。
保存的项目是完整的：照常验证并导出即可。分离运行的录制会在其会话中记录同样的信息
（`cap record status` 中的 `storageLow`、`stopReason`），而 `cap record stop` 会报告这一情况并以状态码 `3` 退出。

### 捕获失败

当 Studio 捕获中途失败时（例如编码器停止），`cap record` 会像在 Cap Desktop 中打开录制一样，
恢复在此之前已捕获的内容，发出带 `"reason":"captureFailed"` 的 `stopped` 事件和带
`"code":"captureFailed"` 的 `error` 事件，并以状态码 `4` 退出。`cap export` 导出被旧版本
标记为失败的 Studio 项目时，也会在导出前以同样方式恢复它。

## 命令

- `cap record start` / `record stop` / `record status` —— 录制（前台，或使用 `--detach` 在后台运行）并管理会话。
- `cap export` —— 将 `.cap` 项目渲染为 mp4/gif/mov。这里的 `--format` 选择的是**容器格式**；机器可读输出请使用 `--json`。
- `cap screenshot` —— 截取屏幕/窗口的静态截图（`--json` → `{path,width,height}`）。
- `cap targets`（`screens`/`windows`/`cameras`/`mics`）—— 枚举捕获输入。
- `cap project inspect` / `validate` / `config get|set` —— 检查并编辑 `.cap` 项目。
- `cap recordings list` —— 列出 Desktop 当前、默认以及之前使用过的存储文件夹中的所有 `.cap` 录制。使用 `--dir <path>` 只列出该目录。
- `cap upload` —— 上传 `.cap` 项目或视频文件并获取分享链接。
- `cap update` —— 下载并安装最新的 Cap Desktop 包，然后修复 `cap` shim。
- `cap doctor` / `version` / `guide` —— 诊断信息、版本信息和智能体能力清单。
- `cap automations list` —— 列出 Cap Desktop 中配置且 CLI 会遵循的自动化规则。
- `cap desktop status|install-cli|uninstall-cli` —— 管理 PATH 上的 `cap` shim。
- `cap completions <shell>` —— shell 补全脚本（bash/zsh/fish/powershell）。

## 自动化

自动化是在 Cap Desktop（设置 → 自动化）中编写的 `触发条件 →（条件）→ 操作` 规则，并持久化到其存储中。
由于 CLI 共享该存储（以及 `cap-automation` 引擎），它会在 `cap screenshot`、`cap record` 结束和
`cap upload` 之后自动运行相同的规则——例如“截图时保存一份副本到 `~/Shots` 并 POST 到 webhook”。
剪贴板、OCR、通知和打开编辑器操作仅限桌面端，在 CLI 上会被跳过；其余操作
（保存、导出、上传、运行命令、webhook、在文件管理器中显示、应用预设、删除）都会执行。
使用 `cap automations list --json` 查看生效的规则。录制或截图时传入 `--no-automations` 可跳过它们。

运行 `cap --help` 或 `cap <command> --help` 查看完整的参数文档。
