# Cap Raycast Extension

Control [Cap](https://cap.so) directly from Raycast on macOS.

## Commands

| Command | Description |
| --- | --- |
| **Start Recording** | Starts a new Cap recording using your saved Cap Desktop defaults (mode, camera, microphone, system audio) and primary display, with optional mode and display arguments. |
| **Stop Recording** | Stops the active Cap recording and copies the finished recording's shareable video URL to your clipboard by default. |
| **Open Dashboard** | Opens your Cap web dashboard (`https://cap.so/dashboard`, or your configured self-hosted Cap server). |
| **Recent Recordings** | Lists recent local `.cap` recordings so you can copy their shareable video URLs, open them in the Cap Editor, or reveal them in Finder. |
| **Take Screenshot** | Triggers Cap Desktop screenshot actions (`area`, `window`, `fullscreen`, `previous`, `all-in-one`, `scrolling`, `timer`, `text`, `history`, `pin-last`). |
| **Open Settings** | Opens Cap Desktop settings directly to any settings section. |

## Prerequisites

- [Cap Desktop](https://cap.so/download) installed on macOS.
- On the first deep-link invocation, approve the Cap **URL Scheme API** prompt in Cap Desktop so Raycast can trigger `cap-desktop://` actions.

## Preferences

- **Default Recording Mode**: Use your saved Cap Desktop default (`Instant` or `Studio`), or override it in Raycast.
- **Default Display Name**: Leave blank to auto-detect your macOS primary display (`NSScreen.localizedName`), or specify a display name explicitly.
- **Copy Video URL on Stop**: Enabled by default; copies the recording's shareable link to your clipboard after stopping.
- **Cap Server URL**: Optional override for self-hosted Cap deployments (falls back to Cap Desktop's configured `serverUrl`, then `https://cap.so`).

## Development

```bash
cd extensions/raycast
bun install
bun test
bun run typecheck
bun run dev
```
